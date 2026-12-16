package main

import (
	"bufio"
	"fmt"
	"os"
	"strconv"
	"strings"
)

var values = []int{1000, 900, 500, 400, 100, 90, 50, 40, 10, 9, 5, 4, 1}
var symbols = []string{"M", "CM", "D", "CD", "C", "XC", "L", "XL", "X", "IX", "V", "IV", "I"}

func toRoman(n int) string {
	var b strings.Builder
	for i, v := range values {
		for n >= v {
			b.WriteString(symbols[i])
			n -= v
		}
	}
	return b.String()
}

func fromRoman(s string) (int, bool) {
	n, rest := 0, s
	for i, v := range values {
		for strings.HasPrefix(rest, symbols[i]) {
			n += v
			rest = rest[len(symbols[i]):]
		}
	}
	if rest != "" || n == 0 || n > 3999 || toRoman(n) != s {
		return 0, false
	}
	return n, true
}

func main() {
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		line := sc.Text()
		if n, err := strconv.Atoi(line); err == nil {
			if n >= 1 && n <= 3999 {
				fmt.Println(toRoman(n))
			} else {
				fmt.Println("error")
			}
		} else if n, ok := fromRoman(line); ok {
			fmt.Println(n)
		} else {
			fmt.Println("error")
		}
	}
}
