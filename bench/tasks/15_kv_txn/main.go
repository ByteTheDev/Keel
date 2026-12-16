package main

import (
	"bufio"
	"fmt"
	"maps"
	"os"
	"strings"
)

func main() {
	db := map[string]string{}
	var saved []map[string]string
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		f := strings.Split(sc.Text(), " ")
		switch f[0] {
		case "SET":
			db[f[1]] = f[2]
		case "GET":
			if v, ok := db[f[1]]; ok {
				fmt.Println(v)
			} else {
				fmt.Println("NULL")
			}
		case "DEL":
			delete(db, f[1])
		case "COUNT":
			n := 0
			for _, v := range db {
				if v == f[1] {
					n++
				}
			}
			fmt.Println(n)
		case "BEGIN":
			saved = append(saved, maps.Clone(db))
		case "ROLLBACK":
			if len(saved) == 0 {
				fmt.Println("NO TRANSACTION")
			} else {
				db = saved[len(saved)-1]
				saved = saved[:len(saved)-1]
			}
		case "COMMIT":
			if len(saved) == 0 {
				fmt.Println("NO TRANSACTION")
			}
			saved = nil
		}
	}
}
