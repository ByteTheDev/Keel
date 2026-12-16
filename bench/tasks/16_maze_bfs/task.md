# Maze shortest path
stdin is a rectangular grid of `#` (wall), `.` (open), one `S` and one `E`.
Moves go up, down, left, right. Find a shortest path with BFS, exploring neighbours in the
order up, down, left, right and keeping the first parent found. Print `steps N`, then the
grid with the path's open cells (excluding S and E) replaced by `*`. If E is unreachable,
print `no path`.
