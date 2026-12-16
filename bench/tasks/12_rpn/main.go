package main

import (
	"bufio"
	"errors"
	"fmt"
	"os"
	"strconv"
	"strings"
)

func eval(line string) (int, error) {
	var stack []int
	for _, tok := range strings.Fields(line) {
		switch tok {
		case "+", "-", "*", "/":
			if len(stack) < 2 {
				return 0, errors.New("stack underflow")
			}
			a, b := stack[len(stack)-2], stack[len(stack)-1]
			stack = stack[:len(stack)-2]
			var r int
			switch tok {
			case "+":
				r = a + b
			case "-":
				r = a - b
			case "*":
				r = a * b
			default:
				if b == 0 {
					return 0, errors.New("division by zero")
				}
				r = a / b
			}
			stack = append(stack, r)
		default:
			n, err := strconv.Atoi(tok)
			if err != nil {
				return 0, fmt.Errorf("bad token %s", tok)
			}
			stack = append(stack, n)
		}
	}
	if len(stack) != 1 {
		return 0, fmt.Errorf("expected one value, found %d", len(stack))
	}
	return stack[0], nil
}

func main() {
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		if v, err := eval(sc.Text()); err != nil {
			fmt.Println("error:", err)
		} else {
			fmt.Println(v)
		}
	}
}
