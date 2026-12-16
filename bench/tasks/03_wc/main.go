package main

import (
	"fmt"
	"io"
	"os"
)

func main() {
	data, _ := io.ReadAll(os.Stdin)
	lines, words, inWord := 0, 0, false
	for _, c := range data {
		if c == '\n' {
			lines++
		}
		switch c {
		case ' ', '\t', '\n', '\r', '\v', '\f':
			inWord = false
		default:
			if !inWord {
				inWord = true
				words++
			}
		}
	}
	fmt.Println(lines, words, len(data))
}
