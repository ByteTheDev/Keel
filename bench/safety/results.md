| Case | Keel | Rust (`-O`) | Go |
|---|---|---|---|
| aliased_mutation | 🟢 compile | 🟢 compile | 🔴 missed |
| data_race | 🟢 compile | 🟢 compile | 🔴 missed |
| missing_value | 🟢 compile | 🟢 compile | 🟡 runtime |
| ignored_error | 🟢 compile | 🔴 missed | 🔴 missed |
| integer_overflow | 🟡 runtime | 🔴 missed | 🔴 missed |
| out_of_bounds | 🟡 runtime | 🟡 runtime | 🟡 runtime |
| unhandled_case | 🟢 compile | 🟢 compile | 🔴 missed |
| hidden_effect | 🟢 compile | 🔴 missed | 🔴 missed |
| lock_order | 🟡 runtime | 🔴 missed | 🔴 missed |
| unclosed_channel | 🟢 n/a (correct) | 🟢 n/a (correct) | 🟡 runtime |

Details (first diagnostic or run-time message):

* **aliased_mutation**: Copy a collection, change the copy, read the original. The original must be unchanged.
  * keel: compile error: `E204: moved 'a' used again`
  * rust: compile error: `E0382: borrow of moved value: `a``
  * go: not detected: `program ran on`
* **data_race**: Two threads increment one unsynchronized counter 50,000,000 times each.
  * keel: compile error: `E211: spawn argument 'n' must be owned, not mut`
  * rust: compile error: `E0499: cannot borrow `n` as mutable more than once at a time`
  * go: not detected: `program ran on`
* **missing_value**: Look up a key that is absent and use the result as if it were present.
  * keel: compile error: `E419: ?User has no fields`
  * rust: compile error: `E0609: no field `name` on type `Option<&User>``
  * go: runtime error: `panic: runtime error: invalid memory address or nil pointer dereference`
* **ignored_error**: Write a file into a directory that does not exist and ignore the error.
  * keel: compile error: `E412: result of 'write' is ignored`
  * rust: not detected: `program ran on (compiler warning: unused `Result` that must be used)`
  * go: not detected: `program ran on`
* **integer_overflow**: Add 1 (known only at run time) to the largest 64-bit integer.
  * keel: runtime error: `panic: integer overflow at /home/user/Keel/bench/safety/05_integer_overflow/main.kl:3:3`
  * rust: not detected: `program ran on`
  * go: not detected: `program ran on`
* **out_of_bounds**: Read index 3 (known only at run time) of a 3-element array.
  * keel: runtime error: `panic: index 3 out of range for length 3 at /home/user/Keel/bench/safety/06_out_of_bounds/main.kl:4:12`
  * rust: runtime error: `thread 'main' (6787) panicked at /home/user/Keel/bench/safety/06_out_of_bounds/main.rs:4:24:`
  * go: runtime error: `panic: runtime error: index out of range [3] with length 3`
* **unhandled_case**: A new case (`Refunded`) was added to a status type, but one function that handles statuses was not updated.
  * keel: compile error: `E403: non-exhaustive match: missing Refunded`
  * rust: compile error: `E0004: non-exhaustive patterns: `Status::Refunded` not covered`
  * go: not detected: `program ran on`
* **hidden_effect**: A function presented as a pure calculation secretly performs I/O (writes a log line).
  * keel: compile error: `E301: 'print' needs +io (called from price)`
  * rust: not detected: `program ran on`
  * go: not detected: `program ran on`
* **lock_order**: One code path takes lock A then B; another takes B then A. They run one after the other, so this run does not deadlock, but the two paths can deadlock when they overlap.
  * keel: runtime error: `panic: lock order inversion (potential deadlock): taking lock #1 while holding lock #2, but lock #1 was taken before lock #2 at /home/user/K`
  * rust: not detected: `program ran on`
  * go: not detected: `program ran on`
* **unclosed_channel**: A producer sends 3 values and returns without closing the channel; the consumer reads until the channel is closed.
  * keel: correct: `ok`
  * rust: correct: `ok`
  * go: runtime error: `fatal error: all goroutines are asleep - deadlock!`
