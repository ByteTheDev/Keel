package main

import (
	"bufio"
	"fmt"
	"os"
)

func main() {
	var grid [][]byte
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		grid = append(grid, []byte(sc.Text()))
	}
	h, w := len(grid), len(grid[0])
	var start, goal int
	for y := range grid {
		for x, c := range grid[y] {
			switch c {
			case 'S':
				start = y*w + x
			case 'E':
				goal = y*w + x
			}
		}
	}
	parent := make([]int, w*h)
	for i := range parent {
		parent[i] = -1
	}
	parent[start] = start
	queue := []int{start}
	dirs := []int{-w, w, -1, 1}
	for head := 0; head < len(queue) && parent[goal] == -1; head++ {
		cur := queue[head]
		for _, d := range dirs {
			if (d == -1 && cur%w == 0) || (d == 1 && cur%w == w-1) {
				continue
			}
			next := cur + d
			if next < 0 || next >= w*h || grid[next/w][next%w] == '#' || parent[next] != -1 {
				continue
			}
			parent[next] = cur
			queue = append(queue, next)
		}
	}
	if parent[goal] == -1 {
		fmt.Println("no path")
		return
	}
	steps := 0
	for at := goal; at != start; at = parent[at] {
		if at != goal {
			grid[at/w][at%w] = '*'
		}
		steps++
	}
	fmt.Println("steps", steps)
	for _, row := range grid {
		fmt.Println(string(row))
	}
}
