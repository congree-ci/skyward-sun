# 一加 13T（`sun` / PKX110）移植说明

本分支是 [venti1112/skyward-hummer](https://github.com/venti1112/skyward-hummer)（面向一加 Ace 5 Pro，
代号 `hummer`）的移植：把同一套 Skyward recovery 做成在一加 13T 上能用的镜像，并加上了
OPPO 的在线系统更新。上游是 [kirklin/skyward](https://github.com/kirklin/skyward) 0.5.1
（`43ec6da`）的 Rust 实现。

## 机型

| | |
| --- | --- |
| 机型 | 一加 13T（PKX110，国行） |
| 代号 | `sun` |
| 平台 | 骁龙 8 至尊版（SM8750） |
| 屏幕 | 6.32 英寸，1216 × 2640，560 dpi，圆角 154 px |
| 槽位 | A/B |
| 原厂版本 | `PKX110_17.0.1.201(CN01)`，ColorOS 17 / Android 17 |

## 改了什么

### 1. 设备配置 `devices/sun.toml`

以 Ace 5 Pro 的配置为蓝本，按本机实测值改写：

| 项 | 取值 |
| --- | --- |
| 代号 / 别名 | `sun`；`OP60F5L1`（`ro.product.device`）、`ossi`（原厂 recovery 的构建名） |
| 屏幕 | 1216 × 2640，560 dpi，6.32 英寸，圆角 154 |
| 触摸 | `oplus_bsp_synaptics_tcm2`（Synaptics S3910，绑定在 `synaptics_tcm_spi` 上），不需要原厂触摸守护进程 |
| 振动 | `qcom-hv-haptics`，马达周期 `t_lra_us` = 5882 µs，强度 0.25 / 0.75 |
| WLAN | `qca_cld3_peach_v2` + `rfkill`，固件在 `modem` 分区，配置在 `/vendor/etc/wifi/peach_v2` |
| NFC / 安全元件 | `nxp-nci`，`/dev/nq-nci` 以 0660 交给 `nfc:nfc` |
| 电池 | 挂载 `modem` 后启动 ADSP，让 OPPO 充电驱动拿到 PMIC GLINK |
| 密钥与校准 | 挂载 `persist`（`/mnt/vendor/persist`） |
| 温控 | 运行 `/vendor/bin/init.kernel.post_boot.sh` |
| 原厂 recovery | 禁用 `phoenix_recovery`（原厂 `init.rc` 以 critical 服务启动它，半小时后重启并丢掉 misc 里的启动请求） |
| 备份 / 清除 | `modemst1`、`modemst2`、`fsg`、`fsc`、`persist`；data 备份跳过安全世界目录；清除 OPPO 日志目录 |

### 2. 原厂镜像 `stock/sun/`

用 root 从本机 `recovery_a`（100 MiB 整分区）读出，`zstd -19` 压缩，附 SHA-256。
打包工具以它为底包（本机型原厂包不在可读地址发布，与 Ace 5 Pro 的处理方式一致）。仓库只保留本机型的原厂镜像，Ace 5 Pro 的配置 `devices/hummer.toml` 留作参考。

### 3. 在线系统更新 `crates/skyward-net/src/coloros.rs`

上游的「系统更新」只实现了小米的 OTA 协议。这里补上 **OPPO ColorOS 17** 的：

- 请求体是 JSON，用随机的 **AES-256-CTR** 密钥加密；
- 这把密钥本身用服务器的 **RSA 公钥（OAEP-SHA1）** 封装，放进 `protectedKey` 头
  （`SCENE_1`、一天有效期、`negotiationVersion`）；
- 响应同样用这把密钥解，取 `components[].componentPackets` 的 `url`/`md5`/`size` 和根上的
  `versionName`；
- `2004` / `2100` 视为“没有更新的版本”；
- **没有新版时**，用同分支的一个更老的版本号（如 `PKX110_11.F.01_0100_202001010000`）再问一次，
  让服务器把**当前最新全量包**也交出来——系统刷坏、开不了机时可以靠它覆盖重装。

配置在 `[update]`：`kind = "coloros"`、`server`（中国服务器）、`rui = 7`（ColorOS 17）、`region = 1`。
本机版本号取 `ro.build.version.ota`，展示用 `ro.build.version.display.id`。

### 4. FTP 文件服务器 `crates/skyward-net/src/ftp.rs`

把手机存储通过 FTP 交给同一网络里的电脑，用来传刷机包、取备份：

- 匿名登录，读写都在根目录（`/sdcard`）之内，`..` 越界会被拒；
- 覆盖客户端要用的那部分协议：`LIST/NLST`、`RETR`、`STOR/APPE`、`DELE`、`MKD/RMD`、`RNFR+RNTO`、`SIZE`、`MDTM`、`REST`、`PASV/EPSV`，传输是流式的，不整文件读进内存；
- recovery 启动即监听 2121（被占用时往上找空端口），PC 用 `ftp://<手机IP>:2121` 连接；
- 「高级工具」页显示连接地址，还没连上 WLAN 时提示先连；
- 单元测试在宿主机跑真实 socket：登录、列目录、下载、上传、建目录、越界拒绝。

### 5. 内置浏览器（移植自 skyward-thyme-a11）

浏览器来自 [niuyezi/skyward-thyme-a11](https://github.com/niuyezi/skyward-thyme-a11) 的 `master` 分支，
是那边自己写的一层封装：

- `crates/skyward-browser`：包 AERA 的 WPE WebKit 运行时——首次使用下载约 41 MB（xz，解压约 210 MB，
  sha256 校验，带国内镜像回退），解到 chroot 沙箱里，以独立 uid 启动，C 钩子 `wpe_hook.c` 把页面帧用
  共享内存送进界面；协议、沙箱、下载逻辑都在这个 crate 里；
- `skyward-ui/src/app/browser.rs`：浏览器页（地址栏、前进/后退、刷新、停止、触摸转发、下载列表）；
- `skyward/src/browser.rs`：后台 worker（运行时准备、进程、帧池、下载与崩溃事件）。

移植时只改了这些地方：workspace 成员与依赖、`Screen::Browser`/`BrowserDownloads` 及相关
Action/Effect、state、nav、act、input、pages、search、main/ui 的 worker 接线、15 种语言的
`[browser]` 文案；另外补了它用到的 `Canvas::blit_rgba`（把一帧 RGBA 画到画布）和 `TEAL`。
crate 本身几乎原样，只在 Android 目标下修了一处 clippy 的嵌套 if。

注意：运行时是从第三方仓库（AERA-Plugins/browser）下载并执行的，虽然进了沙箱，仍是信任问题；
首次用完占用 `/data` 约 210 MB，且要解密 data 之后才能用。

### 6. 其它改动

- `[update]` 等配置结构扩展（`skyward-config`），更新任务按 `kind` 分派（`skyward/src/updates.rs`、`ui.rs`）；
- 更新页在“已是最新”时多一行提示，15 种语言的语料都补了 `update.reinstall`；
- 版本号 `0.5.1-sun.1`；
- `.github/workflows/sun.yml`：CI 改为构建本机型（原 `hummer.yml` 移除）；
- README 的机型表、移植表、构建与刷入命令改成 13T。

## 验证到什么程度

已验证：

- `cargo test -p skyward-config`（31 项）、`cargo test -p skyward-net`、clippy 通过；
- 用真实服务器查询通过：以 `PKX110_11.F.10_1000_202505010000` 询问，返回最新
  `PKX110_17.0.1.201(CN01)`（8.3 G，带下载地址与 MD5）；以当前版本询问，经回退逻辑同样返回该包；
- 镜像结构核对：boot header v4、ramdisk 里的 `system/bin/recovery` 是新编的 aarch64 ELF、
  `skyward/device.toml` 含 `[update]`、AVB 页脚正确、整包 100 MiB。

**没有做真机刷入测试。** 触摸、亮度、WLAN、NFC、振动、电量这些是按驱动名/节点/分区核对后写进配置的，
第一次刷之前请确认能进 fastboot、并能刷回 `stock/sun` 的原厂镜像。

## 构建与刷入

见 [README.zh-CN.md](README.zh-CN.md) 的「构建」「安装」两节。命令与 Ace 5 Pro 相同，只把
`DEVICE` 换成 `sun`、配置换成 `devices/sun.toml`、底包换成 `stock/sun/recovery.img`。

刷入需要解锁 bootloader：

```sh
fastboot flash recovery_a skyward-<版本>-sun-<原厂版本>.img
fastboot flash recovery_b skyward-<版本>-sun-<原厂版本>.img
fastboot reboot recovery
```

## 许可证与声明

沿用上游与 Ace 5 Pro 移植的 **GPL-3.0-or-later**。`stock/sun/recovery.img.zst` 是一加/OPPO 的
原厂 recovery 分区，版权归厂商所有，这里只作为打包底包随仓库提供，与 Ace 5 Pro 分支的做法一致；
如果你要再分发，请自行确认合规。刷机有风险，镜像按“现状”提供，作者不承担设备损坏的责任。
