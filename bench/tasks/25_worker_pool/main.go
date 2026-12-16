package main

import (
	"bufio"
	"fmt"
	"os"
	"strconv"
	"sync"
)

type job struct {
	i int
	s string
}

type res struct {
	i int
	h uint64
}

func hash(s string, rounds int) uint64 {
	h := uint64(14695981039346656037)
	for r := 0; r < rounds; r++ {
		for i := 0; i < len(s); i++ {
			h = (h ^ uint64(s[i])) * 1099511628211
		}
	}
	return h
}

func main() {
	sc := bufio.NewScanner(os.Stdin)
	sc.Scan()
	rounds, _ := strconv.Atoi(sc.Text())
	var lines []string
	for sc.Scan() {
		lines = append(lines, sc.Text())
	}
	jobs := make(chan job, 64)
	results := make(chan res, 64)
	var wg sync.WaitGroup
	for w := 0; w < 4; w++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := range jobs {
				results <- res{j.i, hash(j.s, rounds)}
			}
		}()
	}
	go func() {
		for i, l := range lines {
			jobs <- job{i, l}
		}
		close(jobs)
	}()
	go func() {
		wg.Wait()
		close(results)
	}()
	hashes := make([]uint64, len(lines))
	for r := range results {
		hashes[r.i] = r.h
	}
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	for i, l := range lines {
		fmt.Fprintln(out, hashes[i], l)
	}
}
