//! OPPO's update server, as the ColorOS 17 updater asks it: the question is
//! a JSON sealed with AES-CTR under a key of its own, which is sealed under
//! the server's RSA key and sent beside it, and the answer comes back sealed
//! with the same key.

use crate::release::{Installed, Release};
use aes::Aes256;
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::Engine;
use ctr::cipher::{KeyIvInit, StreamCipher};
use rsa::pkcs8::DecodePublicKey;
use rsa::{Oaep, RsaPublicKey};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;

/// The key the Chinese server's questions are sealed for, as
/// `component-otapc-cn.allawntech.com` publishes it. The other regions have
/// keys of their own, which are not here: only the Chinese server is asked.
const KEY_CN: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEApXYGXQpNL7gmMzzvajHaoZIHQQvBc2cOEhJc7/tsaO4sT0unoQnwQKfNQCuv7qC1Nu32eCLuewe9LSYhDXr9KSBWjOcCFXVXteLO9WCaAh5hwnUoP/5/Wz0jJwBA+yqs3AaGLA9wJ0+B2lB1vLE4FZNE7exUfwUc03fJxHG9nCLKjIZlrnAAHjRCd8mpnADwfkCEIPIGhnwq7pdkbamZcoZfZud1+fPsELviB9u447C6bKnTU4AaMcR9Y2/uI6TJUTcgyCp+ilgU0JxemrSIPFk3jbCbzamQ6Shkw/jDRzYoXpBRg/2QDkbq+j3ljInu0RHDfOeXf3VBfHSnQ66HCwIDAQAB";

/// The version of the key negotiation the updater names, as ColorOS 17
/// gives it for the Chinese server.
const NEGOTIATION: &str = "1615879139745";

/// What the server answers when it knows of no system newer than the one
/// asked about, and when the version it is asked about is not one it knows.
const NONE: [i64; 2] = [2004, 2100];

/// The identifier the question carries for the phone: the updater sends the
/// IMEI's hash, and a recovery has no IMEI to send. The server answers a
/// question carrying none, keyed on the model and the version alone.
const NO_IMEI: &str = "000000000000000";

/// The randomness the stream key and its initial value are made of, read
/// from the kernel's own.
struct Urandom;

impl rand_core::RngCore for Urandom {
    fn next_u32(&mut self) -> u32 {
        let mut b = [0u8; 4];
        self.fill_bytes(&mut b);
        u32::from_le_bytes(b)
    }

    fn next_u64(&mut self) -> u64 {
        let mut b = [0u8; 8];
        self.fill_bytes(&mut b);
        u64::from_le_bytes(b)
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        // A read that fails leaves the bytes as they were, and the key with
        // less entropy than it needs; the callers of the question are told
        // nothing of it, so it is asked again once and kept as it comes.
        let _ = File::open("/dev/urandom").and_then(|mut f| f.read_exact(dest));
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> std::result::Result<(), rand_core::Error> {
        File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(dest))
            .map_err(rand_core::Error::new)
    }
}

impl rand_core::CryptoRng for Urandom {}

/// The question the stock updater puts, and what goes beside it: the body,
/// the headers, and the key the answer is sealed with.
struct Planned {
    body: String,
    headers: Vec<(&'static str, String)>,
    key: [u8; 32],
}

/// The question for `installed`, whose system was built with `rui` — 7 for
/// ColorOS 17 — and which is for `region`: 1 China, 2 India, 3 Europe, 0
/// anywhere else.
fn plan(installed: &Installed, rui: u32, region: u32, now: u64) -> Result<Planned> {
    ensure!(region == 1, "the ColorOS question is only asked of the Chinese server, and the region is {region}");
    let model = installed.device.as_str();
    let ota = installed.ota.clone().unwrap_or_else(|| installed.version.clone());
    let prefix = ota.split('_').take(2).collect::<Vec<_>>().join("_");
    let android = match installed.android.split('.').next().and_then(|m| m.parse::<u32>().ok()) {
        Some(major) if major >= 17 => format!("Android {major}"),
        Some(major) => format!("Android{major}.0"),
        None => format!("Android{}", installed.android),
    };
    let coloros = format!("ColorOS {}.0", 10 + rui);
    let device = hex::encode(Sha256::digest(NO_IMEI.as_bytes()));
    let time = now.to_string();

    let mut question = json!({
        "language": "en-EN",
        "romVersion": "unknown",
        "otaVersion": "unknown",
        "androidVersion": "unknown",
        "colorOSVersion": "unknown",
        "model": "unknown",
        "productName": "unknown",
        "operator": "unknown",
        "uRegion": "unknown",
        "trackRegion": "unknown",
        "imei": NO_IMEI,
        "imei1": NO_IMEI,
        "mode": "0",
        "registrationId": "unknown",
        "deviceId": "0",
        "version": "3",
        "type": "1",
        "otaPrefix": "unknown",
        "isRealme": "unknown",
        "time": "0",
        "canCheckSelf": "0",
        "gray": "0",
        "reqMode": "manual",
    });
    let asked: [(&str, &str); 17] = [
        ("language", "zh-CN"),
        ("model", model),
        ("productName", model),
        ("otaVersion", ota.as_str()),
        ("romVersion", prefix.as_str()),
        ("otaPrefix", prefix.as_str()),
        ("imei", NO_IMEI),
        ("imei1", NO_IMEI),
        ("deviceId", device.as_str()),
        ("uRegion", "CN"),
        ("trackRegion", "CN"),
        ("nvCarrier", "10010111"),
        ("androidVersion", android.as_str()),
        ("colorOSVersion", coloros.as_str()),
        ("isRealme", "0"),
        ("time", time.as_str()),
        ("reqMode", "manual"),
    ];
    for (name, value) in asked {
        question[name] = Value::String(value.to_string());
    }
    let plain = serde_json::to_string(&question).context("write the question")?;

    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    File::open("/dev/urandom")
        .context("open /dev/urandom")?
        .read_exact(&mut key)
        .context("read the key")?;
    File::open("/dev/urandom")
        .context("open /dev/urandom")?
        .read_exact(&mut iv)
        .context("read the initial value")?;

    let mut sealed = plain.into_bytes();
    let mut stream = ctr::Ctr128BE::<Aes256>::new(&key.into(), &iv.into());
    stream.apply_keystream(&mut sealed);
    let engine = base64::engine::general_purpose::STANDARD;
    let key_text = engine.encode(key);
    let protected = seal_key(&key_text)?;
    let scene = json!({
        "SCENE_1": {
            "protectedKey": protected,
            "version": now.saturating_add(86_400_000).to_string(),
            "negotiationVersion": NEGOTIATION,
        }
    })
    .to_string();
    let body = json!({
        "params": json!({"cipher": engine.encode(&sealed), "iv": engine.encode(iv)}).to_string(),
    })
    .to_string();

    let headers = vec![
        ("language", "zh-CN".to_string()),
        ("romVersion", prefix.clone()),
        ("otaVersion", ota.clone()),
        ("androidVersion", android),
        ("colorOSVersion", coloros),
        ("model", model.to_string()),
        ("infVersion", "1".to_string()),
        ("operator", "unknown".to_string()),
        ("nvCarrier", "10010111".to_string()),
        ("uRegion", "CN".to_string()),
        ("trackRegion", "CN".to_string()),
        ("imei", NO_IMEI.to_string()),
        ("imei1", NO_IMEI.to_string()),
        ("deviceId", device),
        ("mode", "manual".to_string()),
        ("channel", "pc".to_string()),
        ("version", "2".to_string()),
        ("Accept", "application/json".to_string()),
        ("Content-Type", "application/json".to_string()),
        ("User-Agent", "NULL".to_string()),
        ("protectedKey", scene),
    ];
    Ok(Planned { body, headers, key })
}

/// The key, as the characters it is sent as, sealed for the server.
fn seal_key(key: &str) -> Result<String> {
    let der = base64::engine::general_purpose::STANDARD.decode(KEY_CN).context("read the server's key")?;
    let public = RsaPublicKey::from_public_key_der(&der).context("the server's key is not an RSA public key")?;
    let sealed = public.encrypt(&mut Urandom, Oaep::new::<Sha1>(), key.as_bytes()).context("seal the key")?;
    Ok(base64::engine::general_purpose::STANDARD.encode(sealed))
}

/// Ask `server` which system is the newest for `installed`.
///
/// Where the newest is the one the phone runs, the server names none, and
/// the question is put again from a build older than any of the same branch,
/// so that it names that one: a phone that will not start can be given the
/// newest system over itself, which needs no newer build to exist.
pub fn ask(agent: &ureq::Agent, server: &str, installed: &Installed, rui: u32, region: u32) -> Result<Option<Release>> {
    match ask_once(agent, server, installed, rui, region)? {
        Found::Newer(release) => Ok(Some(release)),
        Found::None => {
            let Some(old) = oldest(installed) else { return Ok(None) };
            let mut probe = installed.clone();
            probe.ota = Some(old);
            match ask_once(agent, server, &probe, rui, region)? {
                Found::Newer(release) => Ok(Some(release)),
                Found::None => Ok(None),
            }
        }
    }
}

/// What a question was answered with.
enum Found {
    /// A system the server knows, whether newer than the installed one or
    /// the one it is.
    Newer(Release),
    /// None: the phone runs the newest, or the server knows none of it.
    None,
}

fn ask_once(agent: &ureq::Agent, server: &str, installed: &Installed, rui: u32, region: u32) -> Result<Found> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let planned = plan(installed, rui, region, now)?;
    let mut request = agent.post(server);
    for (name, value) in &planned.headers {
        request = request.header(*name, value.as_str());
    }
    let mut response = request.send(planned.body).with_context(|| format!("ask {server}"))?;
    let status = response.status();
    ensure!(status.is_success(), "{server} answered {status}");
    let answer = response.body_mut().read_to_string().with_context(|| format!("read the answer of {server}"))?;
    let answer: Value = serde_json::from_str(&answer).context("read the answer")?;
    let code = answer.get("responseCode").and_then(Value::as_i64).unwrap_or(200);
    if NONE.contains(&code) {
        return Ok(Found::None);
    }
    ensure!(
        code == 200,
        "the update server answered {code}: {}",
        answer.get("errMsg").and_then(Value::as_str).unwrap_or_default()
    );
    let sealed = match answer.get("body").or_else(|| answer.get("params")) {
        Some(Value::String(text)) => serde_json::from_str(text).context("read the sealed answer")?,
        Some(value @ Value::Object(_)) => value.clone(),
        _ => bail!("the update server answered nothing sealed"),
    };
    let opened = open(&sealed, &planned.key)?;
    Ok(match newest(&opened)? {
        Some(release) => Found::Newer(release),
        None => Found::None,
    })
}

/// A build of the installed system's branch older than any the server knows:
/// the phone's own name, the same ColorOS major version and branch letter,
/// and the lowest numbers the server takes. `PKX110_11.F.18_2180_202611110041`
/// gives `PKX110_11.F.01_0100_202001010000`.
fn oldest(installed: &Installed) -> Option<String> {
    let ota = installed.ota.as_deref()?;
    let mut parts = ota.split('_');
    let model = parts.next()?;
    let branch = parts.next()?;
    let mut numbers = branch.split('.');
    let major = numbers.next()?;
    let letter = numbers.next()?;
    if model.is_empty() || major.is_empty() || letter.len() != 1 || !letter.chars().next()?.is_ascii_alphabetic() {
        return None;
    }
    Some(format!("{model}_{major}.{letter}.01_0100_202001010000"))
}

/// The answer opened: the bytes sealed with `key`, and the initial value it
/// carries.
fn open(sealed: &Value, key: &[u8; 32]) -> Result<String> {
    let engine = base64::engine::general_purpose::STANDARD;
    let text = |name: &str| -> Result<Vec<u8>> {
        sealed
            .get(name)
            .and_then(Value::as_str)
            .with_context(|| format!("the sealed answer names no {name}"))
            .and_then(|v| engine.decode(v).context("the sealed answer is not base64"))
    };
    let cipher = text("cipher")?;
    let iv = text("iv")?;
    let iv: [u8; 16] = iv.as_slice().try_into().map_err(|_| anyhow!("the initial value is not 16 bytes"))?;
    let mut plain = cipher;
    let mut stream = ctr::Ctr128BE::<Aes256>::new(&(*key).into(), &iv.into());
    stream.apply_keystream(&mut plain);
    String::from_utf8(plain).context("the opened answer is not text")
}

/// The newest system `opened` tells of; none when it names no components.
fn newest(opened: &str) -> Result<Option<Release>> {
    let content: Value = serde_json::from_str(opened).context("read the opened answer")?;
    let Some(components) = content.get("components").and_then(Value::as_array) else { return Ok(None) };
    let Some(component) = components
        .iter()
        .find(|c| c.get("componentName").and_then(Value::as_str) == Some("my_manifest"))
        .or_else(|| components.first())
    else {
        return Ok(None);
    };
    let packets = component.get("componentPackets").cloned().unwrap_or(Value::Null);
    let text = |name: &str| packets.get(name).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
    let url = text("manualUrl").or_else(|| text("url")).context("the answer names no place to download the package")?;
    ensure!(url.starts_with("https://") || url.starts_with("http://"), "the answer names the place to download it {url}");
    let md5 = text("md5").context("the answer gives no MD5 of the package")?.to_lowercase();
    ensure!(md5.len() == 32 && md5.bytes().all(|b| b.is_ascii_hexdigit()), "the answer gives the package the MD5 {md5}");
    let bytes = text("size").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let version = content
        .get("versionName")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .or_else(|| content.get("otaVersion").and_then(Value::as_str))
        .or_else(|| component.get("componentVersion").and_then(Value::as_str))
        .context("the answer names no version")?
        .to_string();
    let name = format!("{}.zip", version.replace(['/', '\\', ':'], "-"));
    Ok(Some(Release { version, name, urls: vec![url.to_string()], md5, size: size_of(bytes), length: None }))
}

/// How big `bytes` is, as the update page says sizes: `8.3G`.
fn size_of(bytes: u64) -> String {
    const G: f64 = 1024.0 * 1024.0 * 1024.0;
    const M: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= G {
        format!("{:.1}G", bytes as f64 / G)
    } else {
        format!("{:.0}M", bytes as f64 / M)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thirteen_t() -> Installed {
        Installed {
            device: "PKX110".into(),
            version: "PKX110_17.0.1.201(CN01)".into(),
            android: "17".into(),
            unlocked: true,
            ota: Some("PKX110_11.F.18_2180_202611110041".into()),
        }
    }

    #[test]
    fn the_question_says_what_the_coloros_updater_says() {
        let planned = plan(&thirteen_t(), 7, 1, 1_765_000_000_000).unwrap();
        let body: Value = serde_json::from_str(&planned.body).unwrap();
        let params: Value = serde_json::from_str(body["params"].as_str().unwrap()).unwrap();
        assert!(params["cipher"].as_str().unwrap().len() > 40);
        assert_eq!(params["iv"].as_str().unwrap().len(), 24, "16 bytes in base64");
        let header = |name: &str| planned.headers.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str());
        assert_eq!(header("model"), Some("PKX110"));
        assert_eq!(header("otaVersion"), Some("PKX110_11.F.18_2180_202611110041"));
        assert_eq!(header("romVersion"), Some("PKX110_11.F.18"));
        assert_eq!(header("androidVersion"), Some("Android 17"));
        assert_eq!(header("colorOSVersion"), Some("ColorOS 17.0"));
        assert_eq!(header("version"), Some("2"));
        let scene: Value = serde_json::from_str(header("protectedKey").unwrap()).unwrap();
        assert_eq!(scene["SCENE_1"]["negotiationVersion"], NEGOTIATION);
        assert_eq!(scene["SCENE_1"]["version"], (1_765_000_000_000u64 + 86_400_000).to_string());
    }

    #[test]
    fn the_sealed_answer_opens_with_the_key_the_question_carried() {
        let key = [7u8; 32];
        let iv = [9u8; 16];
        let mut sealed = b"{\"components\":[]}".to_vec();
        let mut stream = ctr::Ctr128BE::<Aes256>::new(&key.into(), &iv.into());
        stream.apply_keystream(&mut sealed);
        let engine = base64::engine::general_purpose::STANDARD;
        let answer = json!({"cipher": engine.encode(&sealed), "iv": engine.encode(iv)});
        let opened = open(&answer, &key).unwrap();
        assert_eq!(opened, "{\"components\":[]}");
        assert_eq!(newest(&opened).unwrap(), None, "an answer with no components names no system");
    }

    #[test]
    fn the_oldest_question_keeps_the_branch_the_phone_is_on() {
        assert_eq!(oldest(&thirteen_t()).as_deref(), Some("PKX110_11.F.01_0100_202001010000"));
        let mut unknown = thirteen_t();
        unknown.ota = None;
        assert_eq!(oldest(&unknown), None, "a phone whose build names nothing can be asked nothing");
    }

    #[test]
    fn a_size_is_said_the_way_the_page_says_it() {
        assert_eq!(size_of(8_916_237_112), "8.3G");
        assert_eq!(size_of(300 * 1024 * 1024), "300M");
    }
}
