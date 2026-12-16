package main

import (
	"bufio"
	"errors"
	"fmt"
	"os"
	"strconv"
	"strings"
)

func encode(s string) string {
	var b strings.Builder
	for i := 0; i < len(s); {
		j := i
		for j < len(s) && s[j] == s[i] {
			j++
		}
		fmt.Fprintf(&b, "%d%c", j-i, s[i])
		i = j
	}
	return b.String()
}

func decode(s string) (string, error) {
	var b strings.Builder
	for i := 0; i < len(s); {
		j := i
		for j < len(s) && s[j] >= '0' && s[j] <= '9' {
			j++
		}
		if j == i || j == len(s) {
			return "", errors.New("bad code")
		}
		n, err := strconv.Atoi(s[i:j])
		if err != nil || n == 0 {
			return "", errors.New("bad code")
		}
		b.WriteString(strings.Repeat(s[j:j+1], n))
		i = j + 1
	}
	return b.String(), nil
}

func main() {
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		line := sc.Text()
		switch {
		case strings.HasPrefix(line, "e "):
			fmt.Println(encode(line[2:]))
		case strings.HasPrefix(line, "d "):
			if s, err := decode(line[2:]); err != nil {
				fmt.Println("error")
			} else {
				fmt.Println(s)
			}
		default:
			fmt.Println("error")
		}
	}
}
