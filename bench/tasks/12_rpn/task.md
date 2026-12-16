# RPN calculator
Each stdin line is an expression in reverse Polish notation: space-separated integers and the
operators `+ - * /` (integer division truncating toward zero). Print the result, or one of:
`error: stack underflow`, `error: division by zero`, `error: bad token T`,
`error: expected one value, found N` (N values left; N may be 0 for an empty line).
