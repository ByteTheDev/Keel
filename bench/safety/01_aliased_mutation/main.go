package main

import "fmt"

func main() {
	a := []int{1, 2, 3}
	b := a
	b[0] = 9
	if a[0] == 9 {
		fmt.Println("BUG")
	} else {
		fmt.Println("ok")
	}
}
