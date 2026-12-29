# Vendored rquickjs-sys 0.14.0

This is the published `rquickjs-sys` 0.14.0 crate from crates.io (with QuickJS tests/docs/examples
omitted) plus one fix in `quickjs/quickjs.c`. It is wired in through `[patch.crates-io]` in
`engine/Cargo.toml`.

`quickjs/quickjs.c`, `map_hash_key`: QuickJS hashed integer and float keys as
`(u.u32[0] ^ u.u32[1]) * 3163`, where `u` is the IEEE-754 double representation. For small integers
(such as DOM node IDs), the low 32 bits are zero and the low bits of `u.u32[1]` are also zero, so
multiplying by 3163 still left the low bits zero and caused nearly all integer keys to collide in
a single bucket after masking with `hash_size - 1`, turning `Map`/`Set` lookups O(N). Object and
symbol pointers had a similar alignment issue.

Both paths now mix all 64 bits with the MurmurHash3 64-bit finalizer so high exponent/mantissa and
pointer bits avalanche evenly into the low bucket-mask bits. Remove this vendored copy once
upstream QuickJS/rquickjs ships a proper `map_hash_key` mixer.

Test: `engine/crates/rendrix-js/src/tests.rs`, `map_with_integer_keys_does_not_collide_to_linear_time`.
