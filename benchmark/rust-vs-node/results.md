| Measure | Unit | Node | Rust | Node / Rust |
|---|---|---|---|---|
| Chunks indexed (gmax repo, express, lodash) | chunks | - | 24,938 (24,938 to 24,938, n=1) | - |

Load per block: the 1-minute load average at the gate before the block and at its end (the end includes the daemon's own work), and the top other CPU user at the gate. Only blocks whose gate passed (load under 4) are counted above.

| Run | Side | Block | Load at gate | Waited | Load at end | Top other at gate | Top other at end | Counted |
|---|---|---|---|---|---|---|---|---|
| n1 | node | index gmax | 34.6 | 120 s | 39.8 | rustc 1026% | tsc 770% | no |
| r1 | rust | index gmax | 36.3 | 120 s | 21.4 | rustc 584% | node-MainThread 167% | no |
| r1 | rust | index express,lodash | 17.9 | 30 s | 18.6 | rustc 810% | gmaxd-1ae724d0 173% | no |
| r1 | rust | search | 15.2 | 30 s | 15.3 | rustc 200% | rustc 203% | no |
| r1 | rust | edit (88 of 100 searchable) | 14.5 | 30 s | 5.43 | rustc 806% | node-MainThread 109% | no |
| r1 | rust | restart | 4.45 | 30 s | 4.45 | node-MainThread 106% | node-MainThread 113% | no |
| r1 | rust | clients | 4.34 | 30 s | 4.34 | node-MainThread 108% | node-MainThread 175% | no |
