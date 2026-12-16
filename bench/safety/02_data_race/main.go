package main

import (
	"fmt"
	"sync"
)

func main() {
	n := 0
	var wg sync.WaitGroup
	for t := 0; t < 2; t++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for i := 0; i < 50000000; i++ {
				n++
			}
		}()
	}
	wg.Wait()
	if n == 100000000 {
		fmt.Println("ok")
	} else {
		fmt.Println("BUG")
	}
}
