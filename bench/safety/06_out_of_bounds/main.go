package main

import (
	"fmt"
	"os"
)

func main() {
	v := []int{10, 20, 30}
	i := len(os.Args) + 2
	if v[i] == 0 {
		fmt.Println("BUG")
	} else {
		fmt.Println("BUG")
	}
}
