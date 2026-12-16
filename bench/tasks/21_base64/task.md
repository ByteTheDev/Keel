# Base64
Encode stdin (any bytes) as standard base64 (`A-Z a-z 0-9 + /`, `=` padding). Output lines of
76 characters, each ending with a newline (the last may be shorter). Empty input prints nothing.
