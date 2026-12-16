package main

import (
	"bufio"
	"cmp"
	"fmt"
	"os"
	"strconv"
	"strings"
)

type Stack[T cmp.Ordered] struct{ items []T }

func (s *Stack[T]) Push(x T) { s.items = append(s.items, x) }

func (s *Stack[T]) Pop() (T, bool) {
	var zero T
	if len(s.items) == 0 {
		return zero, false
	}
	x := s.items[len(s.items)-1]
	s.items = s.items[:len(s.items)-1]
	return x, true
}

func Max[T cmp.Ordered](s *Stack[T]) (T, bool) {
	var best T
	if len(s.items) == 0 {
		return best, false
	}
	best = s.items[0]
	for _, x := range s.items {
		best = max(best, x)
	}
	return best, true
}

func show[T any](v T, ok bool) string {
	if !ok {
		return "empty"
	}
	return fmt.Sprint(v)
}

func main() {
	ints := &Stack[int]{}
	strs := &Stack[string]{}
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		f := strings.Split(sc.Text(), " ")
		switch f[0] + " " + f[1] {
		case "i push":
			n, _ := strconv.Atoi(f[2])
			ints.Push(n)
		case "i pop":
			fmt.Println(show(ints.Pop()))
		case "i max":
			fmt.Println(show(Max(ints)))
		case "i size":
			fmt.Println(len(ints.items))
		case "s push":
			strs.Push(f[2])
		case "s pop":
			fmt.Println(show(strs.Pop()))
		case "s max":
			fmt.Println(show(Max(strs)))
		case "s size":
			fmt.Println(len(strs.items))
		}
	}
}
