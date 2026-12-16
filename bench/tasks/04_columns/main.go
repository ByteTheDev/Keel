package main

import (
	"bufio"
	"fmt"
	"os"
	"strings"
)

func main() {
	var rows [][]string
	var widths []int
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		f := strings.Fields(sc.Text())
		if len(f) == 0 {
			continue
		}
		for i, s := range f {
			if i == len(widths) {
				widths = append(widths, 0)
			}
			widths[i] = max(widths[i], len(s))
		}
		rows = append(rows, f)
	}
	for _, r := range rows {
		var b strings.Builder
		for i, s := range r {
			if i+1 == len(r) {
				b.WriteString(s)
			} else {
				fmt.Fprintf(&b, "%-*s  ", widths[i], s)
			}
		}
		fmt.Println(b.String())
	}
}
