package main

import "fmt"

type Tree struct{ l, r *Tree }

func make_(d int) *Tree {
	if d == 0 {
		return &Tree{}
	}
	return &Tree{make_(d - 1), make_(d - 1)}
}

func count(t *Tree) int {
	if t.l == nil {
		return 1
	}
	return 1 + count(t.l) + count(t.r)
}

func main() {
	var max int
	fmt.Scan(&max)
	fmt.Printf("stretch %d nodes %d\n", max+1, count(make_(max+1)))
	long := make_(max)
	for d := 4; d <= max; d += 2 {
		iters := 1 << (max - d + 4)
		total := 0
		for i := 0; i < iters; i++ {
			total += count(make_(d))
		}
		fmt.Printf("%d trees depth %d nodes %d\n", iters, d, total)
	}
	fmt.Printf("long-lived %d nodes %d\n", max, count(long))
}
