# Generic stack
Implement one generic stack type and one generic `max` function over it (each written once,
used for both integers and strings). Commands on stdin, one per line, act on stack `i`
(integers) or `s` (strings):
`i push N`, `s push WORD`: push; `i pop`, `s pop`: print the popped value or `empty`;
`i max`, `s max`: print the largest element (byte order for strings) or `empty`;
`i size`, `s size`: print the element count.
