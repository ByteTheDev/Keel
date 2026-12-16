# Infix calculator
Each stdin line is an integer expression with `+ - * /`, parentheses and spaces; `*` and `/`
bind tighter, all operators are left-associative, `/` truncates toward zero. Numbers are
non-negative integer literals (no unary minus). Print the value or one of:
`error: division by zero`, `error: unexpected X at col C` (X is the offending byte, C counts
bytes from 1, ignoring nothing), `error: unexpected end`.
