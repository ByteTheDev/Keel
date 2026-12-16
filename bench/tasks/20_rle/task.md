# Run-length coding
Each stdin line is `e TEXT` or `d CODE`.
`e`: encode TEXT (any bytes but newline, may be empty) as runs `<count><byte>`, e.g. `aaab` -> `3a1b`.
`d`: decode such a string; the byte after a count may be any byte, including a digit.
Print the result, or `error` if CODE is malformed (a missing count, a count of 0, or a count
not followed by a byte). Any other line prints `error`.
