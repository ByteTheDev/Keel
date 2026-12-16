package main

import (
	"fmt"
	"os"
)

func main() {
	os.WriteFile("/nonexistent-dir/out.txt", []byte("data"), 0o644)
	if _, err := os.Stat("/nonexistent-dir/out.txt"); err == nil {
		fmt.Println("ok")
	} else {
		fmt.Println("BUG")
	}
}
