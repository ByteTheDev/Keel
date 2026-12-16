# CSV department totals
stdin is CSV with header `name,dept,salary`. For each department print
`dept count total avg` (avg = total / count, integer division), sorted by dept.
A row without exactly 3 fields or with a non-integer salary prints
`line N: bad row` (N counts the header as line 1) in input order, before the totals, and is skipped.
Blank lines are ignored.
