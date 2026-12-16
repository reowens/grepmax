# Release stages

Keep the version, commit and qualified files together. A release uses one
`grepmax` npm package and five GitHub downloads. Each installation fetches
only its host archive. Run builds, qualification and registry checks locally.

1. **Prepare locally.** Select the version before qualification. The version
   hook leaves the commit and tag local. With the clean tagged source,
   accepted native payloads and maintenance helpers, run
   `node scripts/release-draft.cjs --notes-file <notes.md>`. This packs
   the release under `.git/local-releases/v<version>/draft/`. Preserve the
   seven files and their checksums. Reuse an existing bundle for later stages.
2. **Review the source and draft.** The draft stage pushes the tag if needed.
   That makes the tagged source and its history public. The release and
   downloads stay in draft. Review the notes and all seven asset digests.
   A retry fills missing uploads and refuses conflicting files. It never
   overwrites a release asset.
3. **Publish with explicit approval.** First make the reviewed commit and
   [manual publisher](../.github/workflows/release.yml) available on `main`
   through a separately authorized push. Review the workflows on each ref
   before pushing. Only publication uses GitHub machine time. A single Ubuntu
   job has a 15-minute limit. It validates the received package against the
   tag and checks the five archives against the receipt, enables the GitHub
   downloads, then publishes the approved tarball with npm trusted publishing.
4. **Verify locally.** Check the public GitHub assets and compare the registry
   tarball with the approved SHA-256. The local verifier allows up to 30 minutes
   for propagation. An expired wait calls for another local check. It never
   triggers publication.
5. **Install separately.** Obtain approval for the host and version. Confirm
   the downloaded tarball digest before changing the installation. Review
   [service and client migration](../README.md#migrating-existing-services-and-agent-paths)
   separately.

The [stage tool](../scripts/release-stage.cjs) accepts `draft`, `publish` or
`verify` followed by `--dry-run` to inspect a saved bundle. The preview
reports a fingerprint of the inputs. The approved operation supplies that
fingerprint in place of `--dry-run` and checks the inputs again. A fingerprint
identifies files. It does not grant permission.

If a request returns an uncertain result, inspect the existing run before
retrying. For a public GitHub release with npm pending, check the registry
first. A confirmed publication failure with the version absent from npm
can reuse the same assets after explicit approval for a new job. If any
checksum differs, stop and investigate the discrepancy.
