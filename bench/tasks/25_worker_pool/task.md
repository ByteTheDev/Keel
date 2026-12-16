# Worker pool
stdin: the first line is R, then one job per line. Run 4 worker threads fed through a
bounded channel (capacity 64); each job's result is H = FNV-1a-64 over the job's bytes,
repeated R times (each round continues from the previous hash, starting from the offset
basis 14695981039346656037; prime 1099511628211). Results return to the main thread over a
second channel, in any order. Print `H line` for every job, in input order.
