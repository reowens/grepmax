# Releasing

A release is built from the commit being released, at release time. It uses
one `grepmax` npm package and one GitHub archive for each platform. Each
installation fetches only its host archive.

No qualification, comparison or smoke run is part of a release. Nothing binds
a release to a frozen commit, saved binaries or a source hash.

1. **Bump the version.** On a clean `main`, `npm version patch` commits and
   tags the new version and pushes `main` and the tag.
2. **Build, draft and publish.** `node scripts/release-draft.cjs --dispatch`
   builds every platform from HEAD, packs the npm package and archives,
   uploads a draft and starts the
   [manual publisher](../.github/workflows/release.yml). That is one Ubuntu job
   with a 15-minute limit, and it needs explicit approval each time. Omit
   `--dispatch` to stop at the draft.
3. **Install.** After npm serves the version,
   `bash scripts/postrelease.sh --install`. Review
   [service and client migration](../README.md#migrating-existing-services-and-agent-paths)
   for services that are not on the npm install.

To retry, run step 2 again. A draft is rebuilt and its files replaced. After
committing a fix, step 2 pushes `main`, moves the unpublished version tag to
the new commit (a forced tag push) and releases it under the same number. A
release that is already public is only dispatched again, with its own files.

Versions go out in order. Don't run step 1 again until the current version is
on npm.

## Build machine

`node scripts/build-natives.cjs --check` lists what is missing: `cargo`, `zig`,
`cargo-zigbuild`, a running Docker for the musl build, and a Mac for the
macOS build (this machine, or one over ssh). Machine settings stay out of the
repo:

| Setting | Holds |
|---|---|
| `git config gmax.buildPath` | folders added to `PATH`, such as zig's |
| `git config gmax.macHost` | ssh host that builds macOS arm64 |
| `git config gmax.macEnv` | settings for that host, such as `PROTOC=...` |

The maintenance helpers come from `lance-maintenance/artifacts`.

## What is still checksummed

The release script records each archive's SHA-256 as it packs it. The
installers check a download against it, and the publisher checks that it
uploads the files the script made. Nobody types or approves these values.
