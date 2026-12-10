# The 13T's stock recovery partition

`recovery.img.zst` is the recovery partition of the build the phone runs,
`PKX110_17.0.1.201(CN01)`, read off the partition itself —
`/dev/block/by-name/recovery_a` of the unlocked phone — and compressed with
`zstd -19`. `recovery.img.sha256` is that partition's own SHA-256.

OnePlus publishes no full package at an address `skyward-pack stock` reads,
so the recovery is not downloaded as the other phones' are: it was read off
the phone with a root shell and is kept here, for the workflow that builds
this one phone to make its image on.

# Refreshing it

After the phone installs a new build, read the partition off it again and
write both files beside this one:

```shell
su -c 'dd if=/dev/block/by-name/recovery_a of=/sdcard/recovery.img bs=4M'
zstd -19 -T0 recovery.img -o recovery.img.zst
sha256sum recovery.img > recovery.img.sha256
```

The image is 100 MiB, the whole partition as it is flashed, so the file here
is the size of the phone's own, less what the empty room in it compresses
to.
