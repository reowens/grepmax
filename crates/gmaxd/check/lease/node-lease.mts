// Node's side of the store lease cross check: gmax's own StoreLease, with the
// same arguments and JSON lines as `gmaxd lease`.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> tsx node-lease.mts --store <dir>
//          --mode shared|exclusive [--timeout-ms n] [--poll-ms n] [--hold-ms n]
//          [--role r] [--then upgrade|downgrade] [--then-hold-ms n]
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
await historical("crates/gmaxd/check/lease/node-lease.mts");
