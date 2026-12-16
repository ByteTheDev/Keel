package main

import (
	"fmt"
	"math"
	"os"
)

func main() {
	var balance int64 = math.MaxInt64
	balance += int64(len(os.Args))
	if balance < 0 {
		fmt.Println("BUG")
	} else {
		fmt.Println("ok")
	}
}
