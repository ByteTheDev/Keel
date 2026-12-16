# INI parser
Parse stdin as INI. Lines are trimmed. Blank lines and lines starting with `;` or `#` are
ignored. `[name]` starts a section (name trimmed, must be non-empty). `key = value` sets a key
(split at the first `=`; key and value trimmed; key must be non-empty) in the current section;
a later assignment replaces an earlier one. Keys before any section belong to section `""`.
Any other line prints `line N: syntax error` (in input order). Then print every setting as
`section.key=value` (just `key=value` for section `""`), sorted by that full name.
