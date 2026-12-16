# Dijkstra
stdin: first line `N M`, then M lines `u v w`: an undirected edge between nodes u and v
(0 <= u, v < N) with weight w >= 0. Print the shortest distance from node 0 to every node
as one line per node, `INF` if unreachable. Print the sum of the finite distances last as
`total T`. Use a binary heap.
