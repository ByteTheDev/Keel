# Shared counter
stdin holds lines of space-separated words. 4 threads share one word -> count map protected by
a lock; thread w handles the lines whose 0-based index i has i % 4 == w, locking the map once
per word. Afterwards print `word count` for every word, sorted by word.
