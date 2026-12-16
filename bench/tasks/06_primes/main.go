package main

import (
	"fmt"
)

func main() {
	var n int
	fmt.Scan(&n)
	composite := make([]bool, n+1)
	count, sum := 0, 0
	for p := 2; p <= n; p++ {
		if composite[p] {
			continue
		}
		count++
		sum += p
		for m := p * p; m <= n; m += p {
			composite[m] = true
		}
	}
	fmt.Println(count, sum)
}
