# Key-value store with nested transactions
Commands on stdin, one per line:
`SET k v`, `GET k` (prints the value or `NULL`), `DEL k`, `COUNT v` (prints how many keys have
value v), `BEGIN` (opens a nested transaction), `ROLLBACK` (undoes the innermost open
transaction), `COMMIT` (makes every open transaction permanent).
`ROLLBACK` and `COMMIT` with no open transaction print `NO TRANSACTION`.
