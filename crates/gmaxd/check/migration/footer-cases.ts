// footer-cases.ts: Node's agent footer (formatIndexStateFooter) for index states around a migration, written to
// footer-node.json, which crates/gmaxd/src/daemon/migration/tests.rs compares with gmaxd's footer.
// Run from the gmax root: node_modules/.bin/tsx crates/gmaxd/check/migration/footer-cases.ts
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/migration/footer-cases.ts");
