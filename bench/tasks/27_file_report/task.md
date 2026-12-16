# File report
The arguments are file paths (relative to the working directory). For each path, in order:
if it can be read, add `PATH: L lines, W words, B bytes` to a report (L = number of `\n`,
W = whitespace-separated words); otherwise add `PATH: not found`. Write the report (one entry
per line) to the file `report.tmp`, read that file back, print its contents, delete it, and
exit with status 1 if any path was missing (0 otherwise).
