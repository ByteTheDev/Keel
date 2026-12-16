# Binary trees
stdin holds D (>= 6). A tree of depth 0 is a single node; depth d has two subtrees of depth d-1.
1. Build one tree of depth D+1 and print `stretch D+1 nodes N`.
2. Build a tree of depth D and keep it.
3. For d = 4, 6, ..., D: build and count 2^(D-d+4) trees of depth d; print `T trees depth d nodes TOTAL`.
4. Print `long-lived D nodes N` for the tree from step 2.
Every tree must be really allocated and traversed to count its nodes.
