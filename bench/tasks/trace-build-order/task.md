The build planner stops with an error when it is run on the commands in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

The message is "the dependencies of test-42 lead back to test-42", raised while a plan is being worked out. By the rules at the top of `graph.ts` the dependencies can never form a cycle, so a plan should never meet one: something was recorded earlier that the rules forbid. Find the fault and fix it so that the program follows its rules for this input and for any other, and prints what the rules say on the line where the problem enters. Keep the output format described in `main.ts`.

In Rift: the files are `graph.rift` and `main.rift`, names are in lower_snake_case (`addDependency` is `add_dependency`), and a function that raises an error in TypeScript returns `Err`. The program reads the commands from standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.
