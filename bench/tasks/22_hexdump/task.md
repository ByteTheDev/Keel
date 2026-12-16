# Hex dump
Dump stdin 16 bytes per line: the offset as 8 lowercase hex digits, then for each of the 16
positions ` xx` (lowercase hex) or three spaces past the end of input, then two spaces and the
bytes as ASCII between `|` (bytes outside 32..126 shown as `.`). Finish with a line holding
the total length as 8 hex digits.
