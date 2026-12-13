# Releasing a version

For the maintainer. A pushed tag `v*` starts the Release workflow (`.github/workflows/release.yml`), which publishes what `install.sh` downloads (see [install.md](install.md)).

1. Check that CI on `main` passes.
2. Set `version` in `Cargo.toml`, e.g. `0.2.0`, run `cargo check` so `Cargo.lock` follows, and commit both.
3. Tag the commit and push it:

   ```sh
   git tag v0.2.0
   git push origin main v0.2.0
   ```

The workflow then:

1. runs CI again on the tagged commit,
2. stops when the tag is not `v` plus the version in `Cargo.toml`,
3. builds `tsmusic-x86_64-unknown-linux-gnu` and `tsmusic-aarch64-unknown-linux-gnu` on Ubuntu 22.04, with opus built in, so they run on glibc 2.35 or newer (the other requirements are in [install.md](install.md)),
4. writes `THIRD_PARTY_LICENSES.txt`, the notices of every crate built into the binary (MIT and the BSD licenses require them in a binary distribution; `just licenses` writes the same file locally),
5. publishes the release with both binaries, the notices, `SHA256SUMS` and notes generated from the changes since the previous tag.

A tag with a suffix, e.g. `v0.2.0-rc.1`, gives a pre-release. `install.sh` skips it unless asked: `TSMUSIC_VERSION=v0.2.0-rc.1`.

Steps 3 and 4 live in `.github/workflows/build.yml`, shared with the builds of main.

## Builds of main

Every push to `main` starts `.github/workflows/main-build.yml`. It runs CI, builds the same files with `build.yml` and replaces the files of the pre-release `main-build`, for `tsmusic update --channel main` and `TSMUSIC_CHANNEL=main` (see [install.md](install.md#builds-of-main)). One build runs at a time and is never cancelled, so the files are never left half replaced: a newer push waits for the running build.

- The version is the next patch version with the number of commits on `main` and the commit, e.g. `0.4.1-main.214+g1a2b3c4` after `0.4.0`. CI passes it to the build in `TSMUSIC_BUILD_VERSION`, and `Cargo.toml` stays as it is. The version sorts after the release it follows and grows with every push.
- The release also holds `VERSION`, which `tsmusic update` reads before it downloads anything. It is uploaded last, after the binaries and `SHA256SUMS`.
- The tag `main-build` moves to each new build. A pre-release never becomes `releases/latest`.

## When it fails

Nothing is published before both builds pass. Delete the tag, fix the cause and tag again:

```sh
git push --delete origin v0.2.0
git tag -d v0.2.0
```

A published release is never replaced: a second run for the same tag fails. Delete the release on GitHub first, or release the next version.

## Requirements

- The repository is public: `install.sh` downloads the script, the binaries and the sums without logging in.
- The runners `ubuntu-22.04` and `ubuntu-22.04-arm` exist. When GitHub retires Ubuntu 22.04, the build moves to the next runner and the glibc requirement in the docs rises with it.
