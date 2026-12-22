# Search a text file with Rift

Each line is a document. Start one process for the file. Send one query per
line on standard input. Each query produces one JSON array on standard output.
The default limit is 10 results. Set a limit from 1 to 100.

```sh
printf 'red apple\nblue sky\nred red rose\n' > fruits.txt
printf 'red\nblue apple\n' | rift run --tasks 8 tools/rift-search -- fruits.txt 2
```

The first query ranks line 3 above line 1 because it repeats the word
`red`. Each result contains the line number, score and original text.
Line numbers start at 1. Empty lines count. Ties favor the earlier line.
A query with no matches returns `[]`.

## How it works

The index maps each word to a list of matching lines. Each entry holds
the line number, word count for that word and total line length in words.
Rift builds up to eight parts of the index in parallel. The job size depends
on the number of lines. Scores use counts across all parts.

Search looks up the distinct words of the query. A document can match any
word. BM25 scores each match by the frequency of the word, the length of
the document and the number of documents with that word. The parameters
are `k1 = 1.2` and `b = 0.75`. A heap keeps only the best results. The score
map still needs one entry per matching document.

The index and source text must fit in memory. A new process rebuilds the
index. Use a new process to pick up file changes. Search converts text to
lowercase. ASCII punctuation and whitespace separate words. All non-ASCII
code points stay in words, including punctuation. Search has no stemming,
phrase matching or language-specific word boundaries.

## Check the results

```sh
cargo build --release
python3 -B tools/rift-search/check.py
```

The check compares the index with a Python scan of all documents. It checks
the ranking, scores, original text, ties, empty input, repeated terms, Unicode
and invalid limits. It runs all three Rift execution modes on small files.
The native tests also compare one and eight workers on 4,099 documents.
