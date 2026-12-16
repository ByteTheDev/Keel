package main

import "fmt"

func steps(n int) int {
	k := 0
	for n != 1 {
		if n%2 == 0 {
			n /= 2
		} else {
			n = 3*n + 1
		}
		k++
	}
	return k
}

func main() {
	var limit int
	fmt.Scan(&limit)
	best, bestSteps := 1, 0
	for s := 1; s < limit; s++ {
		if k := steps(s); k > bestSteps {
			best, bestSteps = s, k
		}
	}
	fmt.Println(best, bestSteps)
}
