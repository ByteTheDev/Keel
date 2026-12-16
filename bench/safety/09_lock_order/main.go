package main

import (
	"fmt"
	"sync"
)

func main() {
	var a, b sync.Mutex
	x, y := 1, 2
	done := make(chan bool)
	go func() {
		a.Lock()
		b.Lock()
		x += y
		b.Unlock()
		a.Unlock()
		done <- true
	}()
	<-done
	go func() {
		b.Lock()
		a.Lock()
		y += x
		a.Unlock()
		b.Unlock()
		done <- true
	}()
	<-done
	fmt.Println("BUG")
}
