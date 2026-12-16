package main

import "fmt"

func main() {
	ch := make(chan int, 8)
	go func() {
		for i := 0; i < 3; i++ {
			ch <- i
		}
	}()
	n := 0
	for v := range ch {
		n += v
	}
	if n == 3 {
		fmt.Println("ok")
	} else {
		fmt.Println("BUG")
	}
}
