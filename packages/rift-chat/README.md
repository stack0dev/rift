# `rift-chat`

A chat app for Claude on macOS and iOS, written in Rift with `rift-ui` and drawn on the GPU by
`rift-ui-native`. A reply shows while it arrives, with its headings, lists, tables, and code.

- `claude.rift` makes the requests of the Claude API and reads the replies. The model is
  `claude-opus-5-6`.
- `chat.rift` is the state and what each event does. `chat_view.rift` and `message.rift` give the
  elements that show.
- `chat_file.rift` reads and writes the chats as JSON.
- `chats.rift` opens the window, and has the jobs and the key.
- `fake_claude.rift` is a server for tests that answers as the Claude API does. `check_chat.rift`
  asks it over the network, and `chat_session.rift` has sessions of a user as examples.

Run these from the root of the repository:

```sh
ant auth login   # or set ANTHROPIC_API_KEY, ant CLI: https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart

export RIFT=target/release/rift
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
. packages/rift-chat/packages.sh
$RIFT run --entry chats.main $packages                    # the app
$RIFT run --entry chats.main $packages -- "$PWD/my.json"  # with another file
$RIFT run --entry chats.images $packages -- /tmp          # writes PNG files, no window
$RIFT run --entry bench_chat.main $packages               # frame times, no window

sh packages/rift-chat/test.sh         # opens no window
sh packages/rift-chat/test_window.sh  # uses the app in a window for some seconds
sh packages/rift-chat/test_ios.sh     # uses the app in a new simulator
```

In zsh, write `${=packages}`. The tests use `fake_claude.rift`, so they use no key and cost
nothing.

## The key

The app looks for a key each time it sends a message, in this order:

1. The keychain. The form of the app puts a key there.
2. The variable `ANTHROPIC_API_KEY`.
3. The sign-in of `ant auth login`. An app on iOS cannot use this.

The key is not in the file of the chats. A recording of a run (`rift run --record`) has the key, so
do not record the app with a key of yours. With `RIFT_CHAT_URL` set to the address of a server for
tests, the app sends the key `test` and does not use the keychain.

An app on a device needs a signature, which also gives it its part of the keychain.

## Requests

- A request that fails before the reply begins goes out again, at most two times.
- A reply that is stopped or that breaks off stays in the chat with a note.
- `fallbacks` is `default`: when the model declines a message for safety, the API can ask another
  model. When all decline, the app says so and you can change the message.
- The app sends each reply back as it came, with its thinking. The server checks that the messages
  before the thinking did not change.
- The model needs an organization that keeps data for 30 days.

The chats are in `~/Library/Application Support/Rift Chat/chats.json`.

## Limits

- You cannot select the text of a message. Each message and each code block has a button that copies
  it.
- A paragraph with both a right-to-left and a left-to-right script goes from left to right.
- There are no pictures, files, or tools.
