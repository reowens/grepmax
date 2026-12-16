// Node's side of the R6-3a2 registry check: 1 operation through gmax's own
// project-registry.ts, answered as `gmaxd registry --op` answers it.
//
//   GMAX_HOME=<home> tsx node-registry.ts '<op json>'
//
// GMAX_HOME must be a scratch folder: PATHS.globalRoot (the registry's home)
// is read from it when the module loads.
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/projects/node-registry.ts");
