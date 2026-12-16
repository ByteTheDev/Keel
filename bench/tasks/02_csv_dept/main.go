package main

import (
	"bufio"
	"fmt"
	"os"
	"sort"
	"strconv"
	"strings"
)

type dept struct{ count, total int }

func main() {
	depts := map[string]*dept{}
	sc := bufio.NewScanner(os.Stdin)
	for n := 1; sc.Scan(); n++ {
		line := sc.Text()
		if n == 1 || line == "" {
			continue
		}
		f := strings.Split(line, ",")
		if len(f) != 3 {
			fmt.Printf("line %d: bad row\n", n)
			continue
		}
		s, err := strconv.Atoi(f[2])
		if err != nil {
			fmt.Printf("line %d: bad row\n", n)
			continue
		}
		d, ok := depts[f[1]]
		if !ok {
			d = &dept{}
			depts[f[1]] = d
		}
		d.count++
		d.total += s
	}
	names := make([]string, 0, len(depts))
	for k := range depts {
		names = append(names, k)
	}
	sort.Strings(names)
	for _, k := range names {
		d := depts[k]
		fmt.Println(k, d.count, d.total, d.total/d.count)
	}
}
