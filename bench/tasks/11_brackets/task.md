# Bracket checker
For each stdin line, check that `()[]{}` are balanced and properly nested (other bytes are
ignored). Print `ok`, or `col C: unexpected X` for the first closer that has no matching opener,
or `col C: unclosed X` for the innermost opener left open at the end of the line.
Columns count bytes from 1.
