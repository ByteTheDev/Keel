package main

import "fmt"

func price(qty int) int {
	fmt.Println("audit: priced", qty)
	return qty * 3
}

func main() {
	if price(2) == 6 {
		fmt.Println("BUG")
	} else {
		fmt.Println("BUG")
	}
}
