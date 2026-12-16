package main

import "fmt"

type User struct{ Name string }

func main() {
	users := map[string]*User{}
	u := users["ann"]
	fmt.Println(u.Name)
}
