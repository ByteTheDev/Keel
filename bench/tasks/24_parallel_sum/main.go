package main

import (
	"fmt"
	"sync"
)

func part(lo, hi int) int {
	s := 0
	for i := lo; i < hi; i++ {
		s = (s + i*i%1000003) % 1000000007
	}
	return s
}

func main() {
	var n, k int
	fmt.Scan(&n, &k)
	sums := make([]int, k)
	var wg sync.WaitGroup
	for w := 0; w < k; w++ {
		wg.Add(1)
		go func(w int) {
			defer wg.Done()
			sums[w] = part(n*w/k, n*(w+1)/k)
		}(w)
	}
	wg.Wait()
	total := 0
	for _, s := range sums {
		total = (total + s) % 1000000007
	}
	fmt.Println(total)
}
