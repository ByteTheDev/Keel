# Parallel sum
stdin holds `N K`. Using K threads, each summing a contiguous slice of [0, N) (worker w takes
[N*w/K, N*(w+1)/K)), compute S = sum of (i*i mod 1000003) over 0 <= i < N, with every partial
and final sum reduced mod 1000000007. Print S.
