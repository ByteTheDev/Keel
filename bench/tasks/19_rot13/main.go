package main

import (
	"io"
	"os"
)

func rot(c byte) byte {
	switch {
	case c >= 'a' && c <= 'z':
		return (c-'a'+13)%26 + 'a'
	case c >= 'A' && c <= 'Z':
		return (c-'A'+13)%26 + 'A'
	}
	return c
}

func main() {
	data, _ := io.ReadAll(os.Stdin)
	for i, c := range data {
		data[i] = rot(c)
	}
	os.Stdout.Write(data)
}
