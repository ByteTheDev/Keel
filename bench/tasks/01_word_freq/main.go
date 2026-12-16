package main

import (
	"fmt"
	"io"
	"os"
	"sort"
	"strings"
)

func main() {
	data, _ := io.ReadAll(os.Stdin)
	isLetter := func(c byte) bool { return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') }
	counts := map[string]int{}
	for i := 0; i < len(data); {
		j := i
		for j < len(data) && isLetter(data[j]) {
			j++
		}
		if j > i {
			counts[strings.ToLower(string(data[i:j]))]++
			i = j
		} else {
			i++
		}
	}
	words := make([]string, 0, len(counts))
	for w := range counts {
		words = append(words, w)
	}
	sort.Slice(words, func(a, b int) bool {
		if counts[words[a]] != counts[words[b]] {
			return counts[words[a]] > counts[words[b]]
		}
		return words[a] < words[b]
	})
	for i := 0; i < len(words) && i < 10; i++ {
		fmt.Println(counts[words[i]], words[i])
	}
}
