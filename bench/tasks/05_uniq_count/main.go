package main

import (
	"bufio"
	"fmt"
	"os"
	"sort"
)

func main() {
	counts := map[string]int{}
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		counts[sc.Text()]++
	}
	lines := make([]string, 0, len(counts))
	for l := range counts {
		lines = append(lines, l)
	}
	sort.Slice(lines, func(a, b int) bool {
		if counts[lines[a]] != counts[lines[b]] {
			return counts[lines[a]] > counts[lines[b]]
		}
		return lines[a] < lines[b]
	})
	for _, l := range lines {
		fmt.Println(counts[l], l)
	}
}
