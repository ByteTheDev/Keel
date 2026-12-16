# Topological order
Each stdin line is `name: dep dep ...` (deps may be empty): `name` must come after each dep.
Every name that appears anywhere is a node. Print one valid order, one name per line, always
choosing the alphabetically smallest node whose deps are all printed. If some nodes can never
be printed, print `cycle among: a b c` with those nodes sorted instead of the order.
