package main

import (
	"bufio"
	"fmt"
	"os"
)

func check(line string) string {
	var stack []int
	pairs := map[byte]byte{')': '(', ']': '[', '}': '{'}
	for i := 0; i < len(line); i++ {
		c := line[i]
		switch c {
		case '(', '[', '{':
			stack = append(stack, i)
		case ')', ']', '}':
			if len(stack) == 0 || line[stack[len(stack)-1]] != pairs[c] {
				return fmt.Sprintf("col %d: unexpected %c", i+1, c)
			}
			stack = stack[:len(stack)-1]
		}
	}
	if len(stack) > 0 {
		j := stack[len(stack)-1]
		return fmt.Sprintf("col %d: unclosed %c", j+1, line[j])
	}
	return "ok"
}

func main() {
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		fmt.Println(check(sc.Text()))
	}
}
