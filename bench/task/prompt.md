This is Commander.js, a library for command-line programs. Add the 20 features below.

For each feature: write the code in `lib/`, add the types to `typings/index.d.ts`, describe it in `Readme.md`, and add tests in `tests/`. New methods can be chained (they return `this`) unless the text says what they return. Use the names and messages exactly as written. "Fails" means `command.error()` with that message and code. In messages, OPTION stands for the flags the option was made with, such as `-p, --port <n>`. Everything that works today has to keep working. You are done when all 20 features are in this folder and `npm test` passes.

**Options** (`new Option(...)`)

1. `.deprecated(message)`: when the option is used on the command line, write `warning: option 'OPTION' is deprecated. MESSAGE` and a newline to stderr, once per parse. Without a message, stop after `deprecated.`. In the help, `deprecated` joins the extra information in brackets after the description, as the last item.
2. `.range(min, max)`: turn the value into a number. If it isn't a number, or is below `min` or above `max`, throw `InvalidArgumentError` with `Allowed range is MIN to MAX.`
3. `.integer()`: turn the value into a whole number. If it isn't one (`1.5`, `abc`, an empty value), throw `InvalidArgumentError` with `Not an integer.`
4. `.split(separator = ',')`: turn the value into an array of strings: `a,b` becomes `['a', 'b']`. If the option is used again, add to the array. The default value isn't kept once the option is used.
5. `.requires(names)`: takes one name or an array, written like in `.conflicts()`. If this option got a value from the command line or the environment and one of the others has no value at all, fail with `error: option 'OPTION' requires option 'OPTION'`, code `commander.missingDependency`.
6. `.maxValues(count)`: for options that take several values (`<files...>`). If more are given on the command line, fail with `error: option 'OPTION' accepts at most COUNT values`, code `commander.tooManyValues`.
7. `.defaultFrom(fn)`: if the option still has no value after the command line and the environment were read, call `fn()` and use what it returns. `getOptionValueSource()` then says `default`. Don't call `fn` if there is a value.
8. `.env(name, ...others)`: accept several environment variables. The first one that is set is used. The help shows them as `env: A, B`. `option.envVar` stays the first name.

**Arguments** (`new Argument(...)`)

9. `.range(min, max)`: the same as for options, with the same message.

**Commands** (`new Command(...)`)

10. `.deprecated(message)`: when this command is run, write `warning: command 'NAME' is deprecated. MESSAGE` and a newline to stderr before its action. Without a message, stop after `deprecated.`.
11. `.examples(list)`: a list of `{ command, description }`. At the end of the command's help, show a section with the title `Examples:`. Each example is a line with two spaces, `$ ` and the command, then a line with four spaces and the description, if there is one.
12. `.epilog(text)`: show this text as the last paragraph of the command's help, after the examples.
13. `.hide(hidden = true)`: leave this command out of its parent's help, or show it again with `false`.
14. `.getCommandByPath(path)`: find a command below this one. `path` is a string such as `'remote add'` or an array of names. Aliases work too. Returns the command, or `undefined`.
15. `.fullName()`: returns the names of all parents and of this command with spaces between them, such as `git remote add`.
16. `.describe()`: returns a plain object: `{ name, description, aliases, arguments, options, commands }`. Each argument is `{ name, description, required, variadic }`. Each option is `{ flags, description, mandatory, defaultValue }`, only those added by the program, without hidden ones. Each command is the same kind of object, without hidden ones and without the built-in `help` command.
17. `.config(values)`: take option values from an object such as `{ port: 80 }`, before parsing. `getOptionValueSource()` says `config`. The environment and the command line win over it. For a name that isn't an option, fail with `error: unknown config key 'NAME'`, code `commander.unknownConfigKey`.
18. `.allowAbbreviatedOptions(allow = true)`: accept the beginning of a long flag if only one flag starts with it, so that `--verb` means `--verbose`, also as `--po=80`. A complete flag always means itself. If several fit, fail with `error: ambiguous option '--ver' could be: --verbose, --version`, with the flags in the order they were added, code `commander.ambiguousOption`. Off unless called.
19. `.exclusive(...names)`: at most one of these options may be used. If two get a value from the command line or the environment, fail with `error: options 'OPTION' and 'OPTION' cannot be used together`, naming the first two in the order of `names`, code `commander.exclusiveOptions`.
20. `.requireOneOf(...names)`: at least one of these options needs a value. If none has one, fail with `error: one of these options is required: 'OPTION', 'OPTION'`, in the order of `names`, code `commander.missingOneOf`.
