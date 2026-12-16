package main

import (
	"bufio"
	"fmt"
	"os"
	"sort"
	"strings"
)

func main() {
	deps := map[string]map[string]bool{}
	add := func(n string) {
		if deps[n] == nil {
			deps[n] = map[string]bool{}
		}
	}
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		name, rest, ok := strings.Cut(sc.Text(), ":")
		if !ok {
			continue
		}
		name = strings.TrimSpace(name)
		add(name)
		for _, d := range strings.Fields(rest) {
			add(d)
			deps[name][d] = true
		}
	}
	names := make([]string, 0, len(deps))
	for n := range deps {
		names = append(names, n)
	}
	sort.Strings(names)
	done := map[string]bool{}
	var order []string
	for {
		next := ""
		for _, n := range names {
			if done[n] {
				continue
			}
			ready := true
			for d := range deps[n] {
				if !done[d] {
					ready = false
				}
			}
			if ready {
				next = n
				break
			}
		}
		if next == "" {
			break
		}
		done[next] = true
		order = append(order, next)
	}
	if len(order) == len(names) {
		for _, n := range order {
			fmt.Println(n)
		}
		return
	}
	var left []string
	for _, n := range names {
		if !done[n] {
			left = append(left, n)
		}
	}
	fmt.Println("cycle among:", strings.Join(left, " "))
}
