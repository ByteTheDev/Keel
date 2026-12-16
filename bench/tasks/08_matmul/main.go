package main

import "fmt"

func main() {
	var n int
	fmt.Scan(&n)
	a := make([]int, n*n)
	b := make([]int, n*n)
	c := make([]int, n*n)
	for i := 0; i < n; i++ {
		for j := 0; j < n; j++ {
			a[i*n+j] = (31*i + 17*j) % 10
			b[i*n+j] = (7*i + 13*j) % 10
		}
	}
	for i := 0; i < n; i++ {
		for k := 0; k < n; k++ {
			x := a[i*n+k]
			for j := 0; j < n; j++ {
				c[i*n+j] += x * b[k*n+j]
			}
		}
	}
	sum, trace := 0, 0
	for i := 0; i < n; i++ {
		trace += c[i*n+i]
		for j := 0; j < n; j++ {
			sum += c[i*n+j]
		}
	}
	fmt.Println(sum, trace)
}
