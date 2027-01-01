## Getting Started

Gale compiles your code into a native executable. Install the compiler, then build and run your first program.

### Installation

Use macOS or Linux on a 64-bit Intel, AMD or Arm machine. On Windows, run the instructions inside WSL.

<!-- gale-install -->
```sh
curl -fsSL https://github.com/i10e-co/gale/releases/latest/download/install.sh | bash
```
<!-- /gale-install -->

Open a new terminal and check the installed version:

```sh
glc --version
```

```text
glc X.Y.Z
```

### Hello World

Create a project in a new folder and enter it:

```sh
glc init hello
cd hello
```

Gale starts at `main`. Replace the contents of `src/main.gl` with:

```gale
import { print } from "std/io"

export function main(): void {
  print("Hello, World!")
}
```

Compile the project, then run the executable:

```sh
glc build
./.gale/debug/hello
```

```text
Hello, World!
```

The import brings `print` into this file. `export` makes `main` visible outside it. The empty parentheses mean it takes no parameters, and `void` means it returns no value.

While editing, use `glc run` to build and run in one step. Try misspelling `print` as `prnt` and run `glc check` to see the error without running the program. Correct it before continuing.

Keep `hello` for the examples. For short snippets, replace only the lines inside `main` and keep the `print` import. When an example has its own `main`, replace the whole file.

# Writing Gale

## Variables

### Let and const

The short examples go inside the `main` function from [Hello World](#hello-world).

Use `let` when a value can change. Use `const` when it should stay the same.

```gale
let count = 1
count = 2
const limit = 10
print(count)
```

```text
2
```

You can assign a new value to `count`, but not to `limit`. Gale checks this before the program runs.

### Type inference

Gale infers a type from the initial value. This example prints the inferred types:

```gale
import { print } from "std/io"
import { typeName } from "std/reflect"

function typeOf<T>(value: T): string {
  return typeName<T>()
}

export function main(): void {
  const age = 25
  const name = "Ada"
  const active = true
  print(typeOf(age))
  print(typeOf(name))
  print(typeOf(active))
}
```

```text
int
string
bool
```

The helper passes the inferred type `T` to `typeName` from the reflection library.

### Explicit types

To declare a type yourself, put it after the variable name and a colon.

```gale
let age: int = 25
const name: string = "Ada"
const active: bool = true
```

A variable keeps its type. Assign the string “twenty” to `age`, then check the project:

```sh
glc check
```

Gale reports that it expected an integer but found a string. The same check applies when Gale infers the type.

### Text and arithmetic

The `print` function displays the result of a calculation:

```gale
import { print } from "std/io"

export function main(): void {
  print(3 * 4)
}
```

```text
12
```

Put quotes around the calculation to print it as text instead.

## Types

### Object types

Use a named type to group fields. A field can hold another object or an array.

```gale
import { print } from "std/io"

type Address = { city: string, country: string }
type User = { name: string, address: Address, tags: string[] }

export function main(): void {
  const user: User = {
    name: "Ada",
    address: { city: "London", country: "UK" },
    tags: ["admin"]
  }
  print(user.address.city)
}
```

```text
London
```

The dots follow the fields from the user to the address and then to the city.

### Standalone functions

A rectangle needs two measurements. If one calculation is all you need, a standalone function does the job:

```gale
import { print } from "std/io"

type Rectangle = { width: int, height: int }

function rectangleArea(r: Rectangle): int {
  return r.width * r.height
}

export function main(): void {
  const box: Rectangle = { width: 3, height: 4 }
  print(rectangleArea(box))
}
```

```text
12
```

### Methods

Now suppose both rectangles and squares need an area. With `impl`, each type can have its own `area` method. Gale uses the type to the left of the dot to choose the method. The fields stay in `type`; adding a method adds no fields to a value.

```gale
import { print } from "std/io"

type Rectangle = { width: int, height: int }

impl Rectangle {
  function area(self): int {
    return self.width * self.height
  }

  function scale(inout self, factor: int): void {
    self.width *= factor
    self.height *= factor
  }
}

export function main(): void {
  let box: Rectangle = { width: 3, height: 4 }
  print(box.area())
  box.scale(2)
  print(box.area())
}
```

```text
12
48
```

`self` is the value before the dot. `area` only reads it. `scale` needs `inout self`, so `box` must be writable. Unlike `append(&copy)`, a method call has no explicit `&` on the receiver. Doubling both measurements multiplies the area by four.

Keep a standalone function when neither argument is the natural receiver, as in `overlap(a, b)`. Choose a method when callers should be able to ask different types the same question. [Generics](#interfaces-and-type-constraints) shows how to total the area of a batch of either shape without writing a second loop.

### Constructors and associated functions

A literal works well when you have every field. What if callers usually have a single side length, or need a standard size? Put those choices on the type itself.

```gale
import { print } from "std/io"

type Rectangle = { width: int, height: int }

impl Rectangle {
  function constructor(side: int): Rectangle {
    return { width: side, height: side }
  }

  function postcard(): Rectangle {
    const width = 6
    const height = 4
    return { width, height }
  }
}

export function main(): void {
  const tile = new Rectangle(5)
  const card = Rectangle.postcard()
  print(tile.height)
  print(card.width)
}
```

```text
5
6
```

`new Rectangle(5)` calls `constructor` and produces an ordinary value. `postcard` has no `self` either: you call it on `Rectangle` before you have a rectangle. In a literal, `{ width, height }` is short for `{ width: width, height: height }`. Callers can still use literals directly.

### Destructuring fields and methods

What if you need the original width and the scaled area? Take a copy of the field and bind both methods in one declaration.

```gale
import { print } from "std/io"

type Rectangle = { width: int, height: int }
impl Rectangle {
  function area(self): int { return self.width * self.height }
  function scale(inout self, factor: int): void {
    self.width *= factor
    self.height *= factor
  }
}

export function main(): void {
  const box: Rectangle = { width: 3, height: 4 }
  let { width, scale, area } = box
  scale(2)
  print(width)
  print(area())
  print(box.area())
}
```

```text
3
48
12
```

Gale evaluates the initializer once. `width` is an independent copy. `scale` and `area` share a receiver within the declaration, separate from `box`. Use `let` for a mutating method; `const { width, area } = box` is enough for reads. A bound method is a local call name. To pass it as a [callback](#first-class-functions), wrap the read in `() => area()`.

### API reference

[Type and method declarations](#declarations) · [Type notation](#type-notation)

## Built-In Data Types

### Strings and numbers

Quotes make a string. Without quotes, these values are numbers. The plus sign joins strings or adds numbers.

```gale
print("2" + "3")
print(2 + 3)
print(2.5 + 3.0)
```

```text
23
5
5.5
```

Use `int` for whole numbers and `float` for numbers with a fractional part.

Suppose seven people share two tables. Integer division tells you how many people you can seat at each table before placing the extra person. Convert before dividing to get the average instead.

```gale
const people = 7
const tables = 2
print(people / tables)
print(people % tables)
print(float(people) / float(tables))
```

```text
3
1
3.5
```

The default `int` is a signed 64-bit integer. `float` is a 64-bit floating-point number. Integer division rounds toward zero. `float(people / tables)` converts an already rounded result. Gale can give a literal the expected type, as in `const level: u8 = 255`, but you must convert variables explicitly. A byte can hold 255 but not 256. See [numeric types](#type-notation) and [runtime checks](#runtime-safety).

### Booleans

A boolean is either `true` or `false`. Comparisons produce booleans.

```gale
print(3 < 5)
print(3 == 5)
```

```text
true
false
```

### Choosing a collection

Use an array when position matters or duplicates should survive. Use a map when you want one value per key. A list of votes might contain the same name ten times; a vote tally needs just one count for that name.

### Arrays

An array stores items of one type in order. Indexes start at zero. Give an empty array a type when Gale can’t infer one.

```gale
let names: string[] = []
names.push("Ada")
names.push("Sam")
print(names[0])
```

```text
Ada
```

### Adding and removing items

```gale
import { print } from "std/io"

export function main(): void {
  let list = ["Rain", "Sun", "Fog"]
  list.push("Snow")
  print(list.pop())
  print(list.slice(0, 2))
  print(list)
}
```

```text
Snow
["Rain", "Sun"]
["Rain", "Sun", "Fog"]
```

The program adds an item to the end, removes it, then takes a slice of the first two items without changing the list.

### Map, filter and reduce

```gale
import { print } from "std/io"

export function main(): void {
  const lines = ["  Rain ", "", " Sun", "   "]
  const words = lines
    .map((line) => line.trim())
    .filter((word) => word.length > 0)
  print(words.join(" and "))
  print(words.reduce(0, (total, word) => total + word.length))
}
```

```text
Rain and Sun
7
```

The `map` step trims whitespace, `filter` removes empty strings and `reduce` adds the remaining lengths.

The starting value of `reduce` is also the answer for an empty list. If you only need the first match, use `find` rather than building an array with `filter` and taking its first item.

### Maps

A map stores values by key. Here the keys are names and the values are scores.

```gale
let scores = new Map<string, int>()
scores.set("Ada", 10)
scores.set("Sam", 8)
print(scores.get("Ada"))
```

```text
10
```

### Counting by key

How often does each word appear in a list? A map stores a count under each word.

```gale
import { print } from "std/io"

export function main(): void {
  let counts = new Map<string, int>()
  for (const word of ["rain", "sun", "rain"]) {
    const before = counts.get(word) ?? 0
    counts.set(word, before + 1)
  }
  print(counts.size())
  print(counts.get("rain"))
  print(counts.get("fog"))
}
```

```text
2
2
null
```

A missing key returns `null`. The fallback starts its count at zero.

This works because a missing count and a count of zero have the same meaning here. For a price list, zero could mean “free”. Check the result of `get` before displaying a price.

### API reference

[Type notation](#type-notation) · [Conversions](std.md#conversions) · [Strings](std.md#strings) · [Arrays](std.md#arrays) · [Maps](std.md#map)

## Control Flow

### Expressions

An expression produces a value. Multiplication comes before addition unless parentheses change the order.

```gale
print(2 + 3 * 4)
print((2 + 3) * 4)
```

```text
14
20
```

### If and else

Use `if` to run code when a condition is true. Use `else` for the alternative.

```gale
const n = 7
if (n % 2 == 0) {
  print("even")
} else {
  print("odd")
}
```

```text
odd
```

The percent sign gives the remainder after division. An even number has no remainder when divided by two.

### Conditional expressions

When you’re choosing between two values, use a question mark and a colon. The first value is for `true`, the second for `false`.

```gale
const count = 2
const label = count == 1 ? "item" : "items"
print(label)
```

```text
items
```

### For loops

A `for` loop can visit each item in an array.

Choose this form when you need the values rather than their positions. Gale rejects changes to the array while the loop reads it. To build a shorter list, collect matching items in a second array or use [filter](#map-filter-and-reduce).

```gale
for (const name of ["Ada", "Sam"]) {
  print(name)
}
```

```text
Ada
Sam
```

A counter loop sets a starting value, checks a condition before each pass and updates the counter afterward.

```gale
for (let i = 0; i < 3; i++) {
  print(i)
}
```

```text
0
1
2
```

### While loops

A `while` loop repeats as long as its condition is true. This one stops when the counter reaches zero.

```gale
let n = 3
while (n > 0) {
  print(n)
  n--
}
```

```text
3
2
1
```

### Break and continue

Use `continue` to skip the rest of one pass. Use `break` to leave the loop entirely.

```gale
for (const n of [1, 2, 3, 4, 5]) {
  if (n == 2) continue
  if (n == 4) break
  print(n)
}
```

```text
1
3
```

### Match cases

A `match` expression selects the first matching case. An underscore covers the remaining cases.

```gale
const status = 404
const message = match (status) {
  200 => "OK",
  404 => "Not found",
  _ => "Other status",
}
print(message)
```

```text
Not found
```

### Unions

A union lists the possible types of a value. Here an ID is either an integer or a string.

### Matching by type

A `match` expression picks the first case that fits. Gale checks that every possibility is covered.

```gale
import { print } from "std/io"

type Id = int | string

function label(id: Id): string {
  return match (id) {
    n as int => `#${n}`,
    name as string => name,
  }
}

export function main(): void {
  print(label(42))
  print(label("Ada"))
}
```

```text
#42
Ada
```

### Tagged unions

A download can be waiting, finished or failed. A string union such as `type State = "waiting" | "done" | "failed"` records the state, but where would you put the file name or error? Give each case exactly the fields it needs.

```gale
import { print } from "std/io"

type Download =
  | { kind: "waiting" }
  | { kind: "done", file: string }
  | { kind: "failed", message: string }

function status(job: Download): string {
  return match (job) {
    { kind: "waiting" } => "Waiting",
    { kind: "done", file } => `Saved ${file}`,
    { kind: "failed", message } => `Retry: ${message}`,
  }
}

export function main(): void {
  const jobs: Download[] = [
    { kind: "done", file: "map.png" },
    { kind: "failed", message: "offline" },
  ]
  for (const job of jobs) print(status(job))
}
```

```text
Saved map.png
Retry: offline
```

The literal `kind` identifies the case. Only the `"done"` arm binds `file`. Try adding `| { kind: "paused" }` to `Download` and running `glc check`. Even though the sample has no paused jobs, `status` now misses a case. A final `_` would accept future cases too, so use it only if they really share a fallback.

### API reference

[Statements and branches](#statements-and-branches) · [Operators](#operators-strongest-first) · [Union types](#type-notation)

## Functions

### Parameters

A parameter names an input and specifies its type. The result type follows the parentheses.

```gale
import { print } from "std/io"

function add(a: int, b: int): int {
  return a + b
}

export function main(): void {
  print(add(2, 3))
}
```

```text
5
```

### Return values

A `return` statement sends a result back to the caller. Functions that don’t return a value use `void` as their result type.

A function that promises a value must deliver it on every path that returns. An early return keeps the empty case out of the calculation:

```gale
import { print } from "std/io"

function pages(items: int): int {
  if (items <= 0) return 0
  return 1 + (items - 1) / 10
}

export function main(): void {
  print(pages(0))
  print(pages(10))
  print(pages(11))
}
```

```text
0
1
2
```

The first item starts a page. Every ten more items start another one. Returning the count instead of printing it lets callers use it in a calculation or check it with `assert(pages(11) == 2)`.

### Copies

Assigning an array copies its value. The copies can share storage until one changes.

### Inout parameters

An `inout` parameter lets a function change the caller’s variable. The ampersand at the call site makes that change explicit.

```gale
import { print } from "std/io"

function append(inout items: int[]): void {
  items.push(3)
}

export function main(): void {
  const original = [1, 2]
  let copy = original
  append(&copy)
  print(original)
  print(copy)
}
```

```text
[1, 2]
[1, 2, 3]
```

The permission lasts only for that call. You can’t pass a constant this way.

Ordinary parameters are read-only. Use a return value when the caller should choose whether to keep the result. Use `inout` when updating an existing value is the point of the call. You can’t give two parameters write access to the same variable in one call.

Here `let copy = original` gives the two names independent values. `append(&copy)` changes only the second one. A [mutex](#mutexes) is different: copying the handle lets two tasks reach the same protected value.

### First-class functions

Functions are values. You can store one in a variable, pass it to another function or return it from a call. Here the first argument specifies which operation to repeat.

```gale
import { print } from "std/io"

function twice(f: (n: int) => int, start: int): int {
  return f(f(start))
}

function addOne(n: int): int { return n + 1 }

export function main(): void {
  print(twice(addOne, 3))
  print(twice((n) => n * 2, 3))
}
```

```text
5
12
```

The first call adds one twice. The second doubles the input twice.

### Captured values

A closure can use a value from the surrounding code.

```gale
import { print } from "std/io"

export function main(): void {
  let minimum = 3
  const popular = (votes: int) => {
    return votes >= minimum
  }
  minimum = 5
  print(popular(4))
  print(4 >= minimum)
}
```

```text
true
false
```

The closure captures the value of `minimum` when it’s created. Later assignments don’t change that copy.

Trying to assign to the captured `minimum` inside `popular` is a compile error. If the threshold should change on each call, pass it as a parameter. If you need to accumulate a result, [reduce](#map-filter-and-reduce) passes the running value to the next call.

### Throwing functions as callbacks

If a callback explicitly returns the union of the success and error types, you can pass a named, non-generic throwing function directly. For example, where `(int, int) => int | string` is expected, `divide` from the error-handling example is shorthand for `(a, b) => catch (divide(a, b)) { e => e }`. The callback returns the error as a value.

```gale
import { print } from "std/io"

function divide(a: int, b: int): int throws string {
  if (b == 0) throw "Cannot divide by zero"
  return a / b
}

function report(f: (int, int) => int | string, divisor: int): string {
  return match (f(6, divisor)) {
    n as int => `Result: ${n}`,
    message as string => `Skipped: ${message}`,
  }
}

export function main(): void {
  print(report(divide, 2))
  print(report(divide, 0))
}
```

```text
Result: 3
Skipped: Cannot divide by zero
```

`report` uses `match` rather than `catch` because the callback’s result already includes both cases. A callback returning only `int` would need an explicit decision about the failure.

### API reference

[Function types](#type-notation) · [Array methods](std.md#arrays) · [Shared values](std.md#stdshared)

## Errors and Logging

### Throwing errors

The `throws` clause declares the error type. Here `throw` ends the call with a message if the divisor is zero.

```gale
import { print } from "std/io"

function divide(a: int, b: int): int throws string {
  if (b == 0) throw "Cannot divide by zero"
  return a / b
}

export function main(): void {
  const result = catch (divide(6, 0)) {
    message => {
      print(message)
      0
    },
  }
  print(result)
}
```

```text
Cannot divide by zero
0
```

### Catching errors

The `catch` block prints the error and returns zero as a fallback. For a nonzero divisor the result is the quotient.

### Propagating errors

A lower-level function often can’t choose a useful fallback. Let’s revisit [the page counter](#return-values). Now the page size comes from a setting. The calculation can reject a bad size without deciding what the user sees.

```gale
import { print } from "std/io"

type PageError = { requested: int }

function pageSize(size: int): int throws PageError {
  if (size <= 0) throw { requested: size }
  return size
}

function pages(items: int, size: int): int throws PageError {
  const perPage = try pageSize(size)
  if (items <= 0) return 0
  return 1 + (items - 1) / perPage
}

export function main(): void {
  for (const size of [10, 0]) {
    const report = catch (pages(11, size)) {
      e => `Use a positive page size, not ${e.requested}`,
    }
    print(report)
  }
}
```

```text
2
Use a positive page size, not 0
```

On success `try` gives `perPage` an integer. On failure it returns the error from `pages` immediately, before division. `throws PageError` tells callers which fields they can use to explain the failure. Choose `null` when absence alone is enough information, `throws` when callers need a reason, and reserve [panics](#errors-and-panics) for broken assumptions.

The `catch` expression above produces either the successful count or a message. If the caller needs an `int` instead, handle the error with an integer fallback as in `divide`.

### Handling several error types

Reading a configuration can fail because the file is missing or because the contents are invalid. Declare both with `throws IoError | ParseError`. A `catch` arm such as `{ line, message } as ParseError => ...` extracts just the fields needed to explain a bad line. Another arm, `e as IoError => ...`, handles the file problem. See the [configuration loader](examples/08_errors.gl).

### Logging to standard error

Use `print` for the result a caller wants to keep. Send progress and diagnostic messages to `eprint` so a pipeline can consume the result without parsing your logs.

```gale
import { print, eprint } from "std/io"

export function main(): void {
  const votes = [3, 5, 8]
  eprint(`Counting ${votes.length} entries`)
  print(votes.sum())
}
```

```text
16
```

The output above is standard output only. Run `glc run > total.txt` in the project. You’ll still see `Counting 3 entries` in the terminal, but `total.txt` will contain just `16`. Logging a failure does not propagate it or change the exit status. Use `throw` when the caller must decide how to recover.

### API reference

[Error handling](#statements-and-branches) · [Runtime failures](#runtime-safety) · [IO](std.md#stdio)

## Schemas

A Gale type can describe both the value your program uses and the JSON other programs send. Declare the fields once. `decode` checks incoming data, `stringify` writes it, and `schema` describes the format for other tools.

### Typed JSON and reflection

Path lookups are convenient for inspecting a document. When the whole response must fit a known record, decode it once and let Gale check field access in the rest of the program.

```gale
import { print } from "std/io"
import { decode, stringify, JsonError } from "std/json"
import { fieldNames } from "std/reflect"

type User = { name: string, nickname: string | null }

export function main(): void throws JsonError {
  const user = try decode<User>('{"name":"Ada","nickname":null}')
  print(user.nickname ?? user.name)
  print(fieldNames<User>().join(", "))
  print(stringify(user))
}
```

```text
Ada
name, nickname
{"name":"Ada","nickname":null}
```

`decode<User>` names the target because the input string alone cannot tell Gale which type you expect. `stringify` infers it from `user`. A nullable field still has to be present: removing `nickname` gives a `JsonError`. `fieldNames<User>()` comes from the type at compile time, not the order of keys in the input. See [codecs and schemas](codecs.md) for validation rules and custom checks.

### Exporting a JSON Schema

Suppose a ticket service accepts a seat reservation. Generate the schema from the same record the service decodes:

```gale
import { print } from "std/io"
import { schema } from "std/json"

type Seat = { row: int, reserved: bool }

export function main(): void {
  print(schema<Seat>())
}
```

```text
{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"row":{"type":"integer","minimum":-9223372036854775808,"maximum":9223372036854775807},"reserved":{"type":"boolean"}},"required":["row","reserved"],"additionalProperties":false}
```

Run `glc run > seat.schema.json` to save the result. Both keys are required. An extra key or a quoted row number fails decoding. If you add a field to `Seat`, regenerate the published schema and check that existing clients still work.

### Validating application rules

An integer row can still be invalid for the venue. Apply `refine` after the structural check to reject impossible values.

```gale
import { print } from "std/io"
import { codec, refine } from "std/codec"

type Seat = { row: int, reserved: bool }

export function main(): void {
  const seats = refine(codec<Seat>(), seat =>
    seat.row < 1 ? "Row numbers start at 1" : "")
  const result = seats.decode('{"row":0,"reserved":true}')
  print(result.error)
}
```

```text
Row numbers start at 1
```

An empty string means the rule passed. The rule runs in Gale; it doesn’t change the exported JSON Schema. Document these extra constraints for clients.

## Null

### Optional values

Check for `null` before using an optional value. Inside the branch, Gale knows `n` is an integer.

```gale
const n: int | null = parseInt("12")
if (n != null) print(n * 2)
```

```text
24
```

### Default values

Converting text to an integer returns `null` if the text isn’t a number. The double question mark supplies a default value.

```gale
import { print } from "std/io"

export function main(): void {
  print(parseInt("42") ?? 0)
  print(parseInt("none") ?? 0)
}
```

```text
42
0
```

If zero and missing input mean different things, check for `null` instead of supplying a default.

### Optional field access

For a missing profile, display “Guest”. An empty nickname is a deliberate choice here.

```gale
import { print } from "std/io"

type Profile = { nickname: string }

function label(profile: Profile | null): string {
  return profile?.nickname ?? "Guest"
}

export function main(): void {
  const profile: Profile = { nickname: "" }
  print(label(null))
  print(`[${label(profile)}]`)
}
```

```text
Guest
[]
```

`?.` skips the field lookup when `profile` is `null`. `??` then supplies the fallback. If several lines need the profile, check it once with `if (profile == null) return "Guest"` and use `profile.nickname` afterward.

### API reference

[Number conversion](std.md#conversions) · [Operators](#operators-strongest-first)

## Generics

### Type parameters

A generic function works with more than one type. Here `T` stands for the type of an item in the list.

```gale
import { print } from "std/io"

function first<T>(items: T[]): T | null {
  if (items.length == 0) return null
  return items[0]
}

export function main(): void {
  print(first([1, 2]))
  print(first(["Ada", "Sam"]))
}
```

```text
1
Ada
```

### Interfaces and type constraints

How much material do we need for a batch of panels? Rectangles store two measurements and squares store one. The calculation needs neither field. It needs the area of each panel.

```gale
import { print } from "std/io"

interface Shape {
  area(self): int
}

type Rectangle = { width: int, height: int }
type Square = { side: int }

impl Rectangle {
  function area(self): int { return self.width * self.height }
}

impl Square {
  function area(self): int { return self.side * self.side }
}

function totalArea<T: Shape>(panels: T[]): int {
  let total = 0
  for (const panel of panels) total += panel.area()
  return total
}

export function main(): void {
  const signs: Rectangle[] = [{ width: 3, height: 4 }, { width: 2, height: 5 }]
  const tiles: Square[] = [{ side: 3 }, { side: 4 }]
  print(totalArea(signs))
  print(totalArea(tiles))
}
```

```text
22
25
```

`<T: Shape>` lets the compiler check `panel.area()` without assuming a `width` or `side` field. Gale checks the method signature, not an `implements` declaration. A new type with a matching method works without changing `totalArea`. A standalone `rectangleArea(r)` works for a rectangle but gives `T` no method to call.

Each call chooses one `T`. Interfaces constrain generic parameters; `Shape[]` is not a way to mix types. Use a [tagged union](#tagged-unions) when one list must hold several known cases and you want the compiler to flag missing cases.

### Generic types and methods

A generic type can keep track of a relationship between inputs and outputs. Swapping a pair changes the order of its types as well as its values.

```gale
import { print } from "std/io"

type Pair<A, B> = { first: A, second: B }

impl<A, B> Pair<A, B> {
  function swap(self): Pair<B, A> {
    return { first: self.second, second: self.first }
  }
}

export function main(): void {
  const entry: Pair<string, int> = { first: "Ada", second: 42 }
  const ranked = entry.swap()
  print(ranked.first + 1)
  print(ranked.second)
}
```

```text
43
Ada
```

`swap` works for any `A` and `B`. An `impl` can also require a bound. In the prelude, `impl<T: Eq> T[]` supplies `indexOf` because finding a match needs equality. `impl<T: Ord> T[]` supplies `sort` because sorting needs an order. A map requires `Hash` on its keys, not its values.

Combine requirements with `+`: `<T: Ord + Hash>` lets a function both sort keys and use them in a map. `Ord` and `Hash` each imply `Eq`. The built-in `Copy` bound (also spelled `Clone`) accepts every value type; it doesn’t promise that a copy is cheap.

Interfaces can take type arguments too. For example, `interface Source<T> { read(self): T }` lets a caller require `Source<string>` rather than accepting any return type.

### API reference

[Generic types and interfaces](#declarations) · [Built-in operations](std.md#the-prelude)

## Modules

### Project structure

This project prints the three most frequent words in a file. It ignores ASCII case, splits on spaces, tabs and line breaks, and keeps punctuation.

Create a new project outside the hello folder:

```sh
glc init words
cd words
printf 'Rain sun rain\nfog sun rain snow\n' > notes.txt
```

Keep the generated greeting library and its test.

### Modules and exports

Put this in `src/count.gl`:

```gale
export function countWords(text: string): Map<string, int> {
  let counts = new Map<string, int>()
  const line = text.replaceAll("\n", " ")
    .replaceAll("\r", " ")
    .replaceAll("\t", " ")
  for (const part of line.split(" ")) {
    if (part.length == 0) continue
    const word = part.toLowerCase()
    counts.set(word, (counts.get(word) ?? 0) + 1)
  }
  return counts
}
```

Each Gale file is a module. Other modules can import names marked `export`.

Keep the counting function separate from file input so a test can give it a few words without creating a file. Export the function callers need and leave implementation helpers local to the module.

### Imports and tests

Put this in `tests/count.gl`:

```gale
import { countWords } from "../src/count"

export function main(): void {
  const counts = countWords("Rain  sun\train\n")
  assert(counts.size() == 2)
  assert(counts.get("rain") == 2)
  assert(counts.get("sun") == 1)
  assert(countWords("").size() == 0)
  assert(countWords("rain,").has("rain,"))
}
```

Run `glc test`. You should see:

```text
PASS tests/count.gl
PASS tests/greet.gl
2 passed, 0 failed
```

Relative imports start from the file containing the import. Omit the .gl extension.

### File input and sorting

Replace `src/main.gl` with this program:

```gale
import { print, eprint, readFile, IoError } from "std/io"
import { args, exit } from "std/process"
import { countWords } from "./count"

type Entry = { word: string, count: int }

function topThree(counts: Map<string, int>): Entry[] {
  let words = counts.keys()
  words.sort()
  let entries: Entry[] = []
  for (const word of words) {
    entries.push({ word, count: counts.get(word) ?? 0 })
  }
  entries.sortBy((a, b) => b.count - a.count)
  return entries.slice(0, min(3, entries.length))
}

export function main(): void throws IoError {
  const files = args()
  if (files.length != 1) {
    eprint("usage: words FILE")
    exit(2)
  }
  const text = try readFile(files[0])
  for (const entry of topThree(countWords(text))) {
    print(`${entry.count} ${entry.word}`)
  }
}
```

```sh
glc check
glc run -- notes.txt
```

The last command prints:

```text
3 rain
2 sun
1 fog
```

The first sort orders words alphabetically. The second sorts by descending count and preserves the earlier order for ties. An empty file produces no output.

### Local packages

Move the counting function to a local library so other projects can import it. Each package has its own gale.toml manifest.

### Library manifest

From the words folder, create a new sibling folder named tally. Use a location where tally does not already exist.

```sh
mkdir -p ../tally/src
mv src/count.gl ../tally/src/lib.gl
```

Save as ../tally/gale.toml:

```toml
[package]
name = "tally"
version = "0.1.0"
kind = "lib"
```

The default entry file for a library is src/lib.gl.

### Application manifest

Use this manifest in words/gale.toml:

```toml
[package]
name = "words"
version = "0.1.0"
kind = "bin"
entry = "src/main.gl"

[dependencies]
tally = { path = "../tally", version = "^0.1" }

[tasks]
sample = "glc run -- notes.txt"
```

The app uses src/main.gl. Its dependency path is relative to its manifest. Gale checks the version of the local package without downloading it.

Replace the existing import of `countWords` in both src/main.gl and tests/count.gl:

```gale
import { countWords } from "pkg/tally"
```

The package name matches the dependency in the manifest.

Run these commands in `words`:

```sh
glc check --manifest-path ../tally/gale.toml
glc test
glc run sample
```

The sample task runs from the project root and passes notes.txt to the program.

Gale splits a task string into words without running a shell. To keep a file name with spaces together, use a list:

```toml
sample = ["glc", "run", "--", "my notes.txt"]
```

Review tasks before running them. They can change files on your computer.

### Package metadata

The package name and version come from the nearest manifest at compile time.

```gale
import { print } from "std/io"
import { packageName, packageVersion } from "std/package"

export function main(): void {
  print(`${packageName} ${packageVersion}`)
}
```

In the words project this prints the name and version declared in its manifest.

For the remaining examples, go back to `hello` so you can keep the finished word counter.

### API reference

[File access](std.md#stdio) · [Project commands](#project-commands)

# Standard Libraries

## IO

### Standard input

This program counts nonempty lines after trimming whitespace.

```gale
import { print, readLine } from "std/io"

export function main(): void {
  let count = 0
  while (true) {
    const line = readLine()
    if (line == null) break
    if (line.trim() != "") count++
  }
  print(count)
}
```

```sh
printf 'Rain\n\nSun\n' | glc run
```

```text
2
```

A blank line produces an empty string. Only `null` marks the end of input.

## Pool

### Pools and handles

Suppose two routes end in the same city. Storing a copy of the city in each route means a rename needs two updates. An array index avoids the copies, but removing an earlier city can make that index point to the wrong one. A handle lets both routes refer to one entry and tells you when that entry is gone.

A pool stores values. Adding an item returns a handle you can use to look it up later. This example links two cities without copying either one.

```gale
import { print } from "std/io"
import { Pool, Handle } from "std/pool"

type City = { name: string, neighbors: Handle<City>[] }

export function main(): void {
  let cities = new Pool<City>()
  const paris = cities.add({ name: "Paris", neighbors: [] })
  const lyon = cities.add({ name: "Lyon", neighbors: [] })
  cities[paris].neighbors.push(lyon)
  cities[lyon].neighbors.push(paris)

  const link = cities[paris].neighbors[0]
  print(cities[link].name)
  cities.remove(lyon)
  const nice = cities.add({ name: "Nice", neighbors: [] })
  print(cities.get(link)?.name ?? "Removed")
  print(cities[nice].name)
}
```

```text
Lyon
Removed
Nice
```

### Removing items

Removing a value invalidates its handle, even if the pool reuses the slot. Use `get` when an item might have been removed. It returns `null` for a stale handle. Indexing with a stale handle causes a panic.

Use each handle only with the pool that issued it.

### Trees and graphs

If each child has one owner and you only travel downward, you may not need handles at all. A growable array can hold the next level of a recursive type. A direct field of the same type would require a value to contain itself.

```gale
import { print } from "std/io"

type Folder = { name: string, children: Folder[] }

function count(folder: Folder): int {
  let total = 1
  for (const child of folder.children) total += count(child)
  return total
}

export function main(): void {
  const root: Folder = { name: "home", children: [{ name: "music", children: [] }] }
  print(count(root))
}
```

```text
2
```

An empty folder counts as one and ends that branch of the recursion. For links back to a parent or across branches, use handles. If links can form a cycle, track which entries you’ve already visited.

## Task

A task lets one part of your program work while another part runs.

Decide who owns the result before starting a task:

| What the workers need | Use |
|---|---|
| Return independent results to one collector | A channel. The collector can own the total. |
| Update one value that other workers also use | A mutex. Hold the lock only for the update. |
| Read the same immutable data | A shared handle. Clone the handle for another owner. |
| Stop early when a result is no longer needed | A cancellation token. Workers must check it. |

`spawn` starts a thread with copies of the values the function uses. The program waits for tasks at exit. For a group that must finish before the next step, [withWorkers](std.md#stdtask) joins the workers before returning.

### Tasks and channels

Add up two groups of numbers in separate tasks. We need both answers, but it doesn't matter which arrives first.

```gale
import { print } from "std/io"
import { Channel, spawn } from "std/task"

export function main(): void {
  const totals = new Channel<int>()
  for (const batch of [[2, 4], [1, 3]]) {
    const out = totals.sender()
    spawn(() => out.send(batch.sum()))
  }
  const first = totals.receive()
  const second = totals.receive()
  print(first + second)
}
```

```text
10
```

Each task sends its sum through the channel. The two sums can arrive in either order. Each `receive` waits for a value, so a third call would block. Use `tryReceive` to check without waiting.

### Mutexes

A mutex lets only one task at a time work with the value inside it. Here the tasks update one count. Each sends a message after its update so we know when to read it.

```gale
import { print } from "std/io"
import { Channel, Mutex, spawn } from "std/task"

export function main(): void {
  const count = new Mutex(0)
  const done = new Channel<bool>()
  for (let i = 0; i < 2; i++) {
    spawn(() => {
      count.lock((inout n) => { n += 1 })
      done.send(true)
    })
  }
  done.receive()
  done.receive()
  const total = count.lock((inout n) => n)
  print(total)
}
```

```text
2
```

Copies of a mutex share one value. Keep the locked section short. Don’t wait for another task that needs the same lock.

### Shared values and cancellation

```gale
import { print } from "std/io"
import { Shared } from "std/shared"
import { cancellationToken, cancel, isCancelled } from "std/task"

export function main(): void {
  const message = Shared.of("Ready")
  const other = message.clone()
  print(other.get())

  const stop = cancellationToken()
  const worker = stop
  print(isCancelled(worker))
  cancel(stop)
  print(isCancelled(worker))
}
```

```text
Ready
false
true
```

Cloning a shared handle gives another owner access to the same value. Reading it returns a copy.

Cancellation is cooperative. The worker must check the token or pass it to a cancellable operation.

In this example `worker` is another copy of the token, not a running task. Both copies see the same flag. Cancelling it does not wake a task blocked in a plain `receive()`. Plan how every waiting task will get its last message.

## Process

### Arguments and defaults

Pass a name to the program when you run it.

```gale
import { print } from "std/io"
import { args } from "std/process"

export function main(): void {
  const name = args().first() ?? "Gale"
  print(`Hello, ${name}!`)
}
```

```sh
glc run -- Ada
```

```text
Hello, Ada!
```

Arguments follow the double dash. The first argument supplies the name. With no arguments, the greeting uses Gale.

Backticks allow a string to include the value of `name`.

Try `glc run -- ""`. This time the program prints `Hello, !`. An empty string is still an argument. `first()` returns `null` only when there are no arguments, and `??` supplies a default only for `null`.

### Multiple arguments

```gale
import { print } from "std/io"
import { args } from "std/process"

export function main(): void {
  for (const name of args()) {
    print(`Hello, ${name}!`)
  }
}
```

```sh
glc run -- Ada Sam
```

```text
Hello, Ada!
Hello, Sam!
```

The loop prints a greeting for each argument. Put a full name in quotes to pass it as one argument.

## Command

### Child processes

```gale
import { print } from "std/io"
import { run, CommandError } from "std/command"

export function main(): void throws CommandError {
  const result = try run(["/bin/echo", "$HOME"], 5, "")
  print(result.code)
  print(result.output.trim())
}
```

```text
0
$HOME
```

Use an absolute executable path followed by separate arguments. No shell expands the dollar sign. The timeout is five seconds.

A failed launch can throw `CommandError`. A program that runs and exits with a nonzero code still gives you a result. Check `code`, `timedOut`, `interrupted` and `omitted` before treating the output as complete. Output combines the two output streams and may contain arbitrary bytes. Filter untrusted text with `plain` from `std/terminal` before displaying it in a terminal.

For incremental output, see [streaming commands](std.md#stdcommand).

## JSON

### Reading a document

JSON is a text format for exchanging data. Here a user has a name but hasn’t set a nickname.

```gale
import { print } from "std/io"
import { parse, JsonError } from "std/json"

export function main(): void throws JsonError {
  const source = `{"users":[{"name":"Ada","nickname":null}]}`
  const doc = try parse(source)
  print(doc.string("/users/0/name") ?? "Unnamed")
  print(doc.get("/users/0/nickname") == null)
  print(doc.raw("/users/0/nickname"))
  print(doc.get("/users/0/email") == null)
}
```

```text
Ada
false
null
true
```

The path selects the first user and then the requested field. Invalid JSON raises `JsonError`.

The nickname field exists and contains JSON null. The email field is missing, so `get` returns Gale’s `null`.

When you know the whole shape, use [typed decoding](#typed-json-and-reflection) instead.

## UTF-8

### UTF-8 text

```gale
import { print } from "std/io"
import { fromBytes, toBytes } from "std/bytes"
import { decodeAt } from "std/utf8"

export function main(): void {
  const data = fromBytes([65, 0, 255])
  print(toBytes(data))
  print(decodeAt(data, 2) == null)
  const text = "café"
  const letter = decodeAt(text, 3)
  if (letter != null) print(text.slice(3, 3 + letter.size))
}
```

```text
[65, 0, 255]
true
é
```

A zero byte doesn't end a Gale string, and a string can contain bytes that aren't valid UTF-8. `decodeAt` checks a byte position. For a valid Unicode value, advance by `size`, not by one. At byte 3 of `café` the size is 2. At byte 2 of `data` the byte 255 can't start a UTF-8 sequence, so the result is `null`.

## HTTP

### HTTP requests

A server can return a valid HTTP response even when the resource isn’t found. This example runs a local server and client.

```gale
import { print } from "std/io"
import { listen, localAddress, accept, read, writeAll, TcpListener, NetError } from "std/net"
import { send, HttpError } from "std/http"
import { spawn } from "std/task"

function reply(server: TcpListener): bool throws NetError {
  const client = try accept(server, 5000)
  let request = ""
  while (!request.includes("\r\n\r\n")) {
    const chunk = try read(client, 1024)
    if (chunk == null || request.length > 8192) return false
    request += chunk
  }
  const head = "HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n"
  try writeAll(client, head + "Connection: close\r\n\r\nGone")
  return true
}

export function main(): void throws NetError | HttpError {
  const server = try listen("127.0.0.1:0")
  const address = try localAddress(server)
  spawn(() => { assert(catch (reply(server)) { e => false }) })
  const response = try send({
    method: "GET", url: `http://${address}/user`,
    headers: [], body: "", timeoutSeconds: 5
  })
  print(response.status)
  print(response.body)
}
```

```text
404
Gone
```

`127.0.0.1` keeps the connection local. Port `0` asks the system to choose an available port. The server runs in a task so it can wait for a request while `main` sends one.

TCP carries the bytes between the two programs. A read may return only part of a message. This one-request demonstration reads until the blank line that ends the request headers. It isn't a general HTTP server.

`send` returns the status and body. If it can't complete the exchange it throws `HttpError` instead. Note the units: `accept` takes milliseconds and `timeoutSeconds` takes seconds. For a large response, `stream` and `readChunk` let you read pieces. A piece needn't end with a whole line or character. Only a final `null` confirms completion. A later read can still fail.

# Reference

## Syntax Reference

Use these tables to look up Gale syntax and operator precedence.

### Declarations

```gale
import { print } from "std/io"

export const LIMIT = 3

type Pair<T> = { left: T, right: T }

function larger<T: Ord>(pair: Pair<T>): T {
  return pair.left > pair.right ? pair.left : pair.right
}

export function main(): void {
  const scores: Pair<int> = { left: LIMIT, right: 5 }
  print(larger(scores))
}
```

```text
5
```

At the top of a file, use imports, `const`, `type`, `interface`, `impl`, named functions or `extern` blocks. `export` makes a declaration available to other modules. Put instructions and variables that change inside functions. There is no top-level `let`. A named function belongs at file level or inside an `impl`; use a closure for a local function value.

| Form | Read it as |
|---|---|
| `import { a, b } from "./lib"` | Bring in two named exports from a nearby module. There are no default imports or import aliases. |
| `const x = 1` or `let x: int = 1` | A fixed name or a writable name with an initial value. |
| `type Pair<T> = { left: T, right: T }` | A named struct with two fields of the same type. |
| `type Id = int \| string` | One of two types. Use `match` to tell them apart. |
| `type Flag = "on" \| "off"` | Exactly two possible strings. |
| `interface Named { name(self): string }` | A method required by a bound such as `<T: Named>`. |
| `function read(path: string): int throws IoError` | A function heading. Success gives an `int`; failure gives an `IoError`. Supply a body in braces. |
| `impl Player` | Group [methods](#methods) for `Player`. Use `self` to read and `inout self` to update. |
| `new Player(name)`, `Player.guest()` | Call a [constructor or associated function](#constructors-and-associated-functions) without a receiver. |
| `impl<T: Ord> T[]` | Add methods only to arrays whose elements meet the [bound](#generic-types-and-methods). |
| `const { width, area } = box` | [Copy a field and bind a method](#destructuring-fields-and-methods). Use `let` for a mutating method. |
| `type Header = extern "C" { tag: u8 }` | Use [C record layout](#memory-layout). |
| `extern "C"` | Declare functions supplied by a C library. Calling them requires `unsafe`. |

### Type notation

| Type | Meaning |
|---|---|
| `int`, `float` | Signed 64-bit integer (`i64`) and 64-bit floating-point number (`f64`). See [conversions](#strings-and-numbers). |
| `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64` | Signed (`i`) or unsigned (`u`) integers. The suffix counts bits. |
| `isize`, `usize`, `f32` | Signed or unsigned pointer-sized integer, or 32-bit floating-point number. |
| `bool`, `string` | Truth value or immutable byte string. `length` counts bytes, not [Unicode characters](#utf-8-text). |
| `type Grid = int[][]` | A type alias for an array of rows. Each row is an array of integers. |
| `void`, `never` | Returns with no value, or never returns to the caller, as with `exit`. |
| `T[]`, `T[4]` | A growable array, or four items stored inline. |
| `T \| null` | A value that can be absent. There's no shorthand `T?`. |
| `(int \| null)[]` | A list whose entries can be missing. `int[] \| null` means the list itself can be absent. |
| `(n: int) => string \| null` | A function that can return a string or `null`. |
| `((n: int) => string) \| null` | A function that returns a string, or no function at all. |
| `Map<string, int>` | Keys are strings; values are integers. Leave a space before `=` so `>` and `=` stay separate. |
| `*u8` | A raw pointer to a byte. See [Unsafe Code and C](#unsafe-code-and-c). |

A callback type can omit argument names: `(int) => string` and `(n: int) => string` describe the same calls. Use `(inout n: int) => void` for a callback that updates its argument, as in [the mutex example](#mutexes).

### Names, literals and comments

Names are case-sensitive. Begin with an ASCII letter or `_`, then use letters, digits or `_`. `player2` and `Player2` are different names. In a pattern, `_` ignores a value. You can use non-ASCII text inside strings and comments.

- Numbers: `42`, `1_000`, `0xFF`, `0.5`, `2.5e-3`. Include digits on both sides of a decimal point. The digits of an integer literal must fit in the range 0 to 2⁶³ − 1 before Gale applies a minus sign or looks at the target type.
- Text: `"rain"` and `'rain'` are both strings. A backtick template can span lines and insert expressions with `${...}`.
- Comments: `//` to the end of the line, or `/*` through the next `*/`. Block comments don't nest.

```gale
import { print } from "std/io"

export function main(): void {
  print("caf\u{E9}")
  print(`\${price} stays literal`)
  print("one\ntwo")
}
```

```text
café
${price} stays literal
one
two
```

| Escape | Meaning |
|---|---|
| `\n`, `\t`, `\r`, `\0` | Line break, tab, carriage return, zero byte |
| `\\`, `\"`, `\'` | Backslash, double quote, single quote |
| `` \` ``, `\$` | Backtick, dollar sign |
| `\u{E9}` | A Unicode value written in hexadecimal |

### Statement endings

Use a newline or `;` between statements. The last statement before `}` needs no semicolon. A leading `.` or binary operator can continue an expression on the next line. A leading `(` or `[` starts a new statement rather than calling or indexing the previous line. Keep a return value on the same line as `return`.

### Patterns in match and catch

| Pattern | What it selects |
|---|---|
| `0`, `"ready"`, `false`, `null` | A literal value. |
| `n as int` | The integer case of a [type union](#matching-by-type), bound to `n`. `as` here tests a type, not a conversion. |
| `{ kind: "done", file }` | A [tagged case](#tagged-unions), binding its `file` field. |
| `{ line, message } as ParseError` | A specific [error type](#handling-several-error-types) and two of its fields. |
| `other`, `_` | Any remaining value. The first form gives it a name, the second ignores it. |

After `=>`, braces start a block. Its final expression supplies the result. To return a record literal directly, put it in parentheses: `n => ({ value: n })`.

### Statements and branches

| Form | When to use it |
|---|---|
| `if (ready) start()` | Choose a statement. Add `else` for the alternative. |
| `while (n > 0) n--` | Repeat while a condition holds. |
| `for (const x of xs)` | Visit each item in order. Supply a statement or block after the parentheses. |
| `for (let i = 0; i < n; i++)` | Set up a counter, test it before each turn and advance it afterwards. |
| `break`, `continue` | Leave the nearest loop, or skip the rest of this turn. |
| `append(&items)` | Allow a function to update a variable through an [inout parameter](#inout-parameters). |
| `unsafe { ... }` | Take responsibility for operations such as [calls to C](#calling-c-functions). |
| `return value`, `throw error` | End a call with a result or a declared error. Keep the result on the `return` line. |
| `match (n) { 0 => "none", _ => "some" }` | Pick the first pattern that fits. Cover every case. |
| `try load()`, `catch (load()) { e => 0 }` | Pass an error to the caller or handle it here. |

### Operators, strongest first

Higher rows bind more tightly. Use parentheses to override the order.

| Form | Meaning |
|---|---|
| `f(x)`, `a[i]`, `a.b`, `a?.b`, `i++`, `i--` | Call, index, field, optional access, add or subtract one |
| `!`, `-`, `&`, `try` | Logical not, negation, mark an `inout` argument, pass on an error |
| `*`, `/`, `%` | Multiply, divide, remainder |
| `+`, `-` | Add or join strings, subtract |
| `<`, `<=`, `>`, `>=` | Order |
| `==`, `!=` | Equality and inequality by value, without type conversion |
| `&` | Bitwise AND on integers |
| `\|` | Bitwise OR on integers |
| `&&` | Logical AND on booleans |
| `\|\|` | Logical OR on booleans |
| `??` | Fallback for `null` |
| `? :` | Choose one of two expressions |
| `=`, `+=`, `-=`, `*=`, `/=`, `%=` | Store a result |

Binary operations of equal precedence group from the left. Nested conditionals group from the right. Assignment produces no value, so assignments cannot be chained.

`i++` and `i--` update a variable without producing a value. Use a separate statement instead of `a[i++]`. In a boolean test, `&&` skips the right side if the left is false; `||` skips it if the left is true.

An ampersand marks a writable argument at a call site. Between integers it computes bitwise AND.

```gale
import { print } from "std/io"

export function main(): void {
  const read = 1
  const write = 2
  const permissions = read | write
  print((permissions & read) != 0)
}
```

```text
true
```

### Reserved words

```keywords
as        async     await     break     catch     const
continue  else      export    extern    false     for
function  if        impl      import    inout     interface
let       match     new       null      return    self
throw     throws    true      try       type      unsafe
while
```

`from` in an import and `of` in a loop are ordinary names elsewhere. `constructor` has a special meaning in an `impl`. `async` and `await` are reserved but not available. For work that runs concurrently, use [tasks](#task).

## Tools

### Project commands

From the `hello` project, try:

```sh
cd src
glc check
glc check --manifest-path ../gale.toml
cd ..
```

Gale searches parent folders for gale.toml unless you supply a manifest path.

| Command | Result |
|---|---|
| `glc init hello` | Creates an app without replacing existing source files. `--lib` creates a library. `--name books` sets the package name. |
| `glc check` | Checks the entry file, its imports and the test programs. |
| `glc run -- Ada` | Builds the app, runs it in your current folder and returns its exit status. |
| `glc build` | Writes `.gale/debug/NAME`. With `--release` it writes `.gale/release/NAME`. Use `-o PATH` to pick the file. Building a source library checks it without making an executable. |
| `glc test` | Builds each file matching `tests/*.gl` as a separate program and runs it in the package folder. A nonzero exit fails the test. |
| `glc fmt` | Formats project files. Give paths to select files, or add `--check` to report differences without writing. |
| `glc doc` | Writes a page for the project's exported declarations to `.gale/doc/index.html`. |
| `glc run sample` | Runs the `sample` task in the package folder. The task receives the tool path in `GLC`. |
| `glc bench` | Times programs in `benches/*.gl` in release mode. The default is five measured runs. `--iterations` accepts 1 through 1,000. |
| `glc install --prefix DIR` | Installs the project's release executable under `DIR/bin`. The default is `~/.local/bin`. It refuses to overwrite an existing command. |

Arguments after the double dash go to your program. Named tasks run from the project root.

The install command installs your application. To update Gale itself, use the [Gale installer](#installation).

### Development and generated files

| Command | When to use it |
|---|---|
| `glc dev -- Ada` | Watch a trusted app and reload changes while it runs. Requires the system `cc`. A manifest task named `dev` runs with `glc run dev` instead. See [hot reload](hot-reload.md). |
| `glc embed public src/site.gl` | Generate a module of [static assets](assets.md) before compiling. Include only files you intend to distribute. Regenerate it when they change. |
| `glc codecs models.gl` | Print bindings for exported records in projects that use generated code. For new code, [typed JSON](#typed-json-and-reflection) needs no generation step. |

### Compiler backends

LLVM is the default in standard builds. Gust is Gale’s own backend for Apple silicon Macs. The older name `native` is still accepted.

To compare the two on Apple silicon, try the same tests twice:

```sh
glc test --release --backend gust
glc test --release --backend llvm
```

The backend option also works with build, run, dev, bench and install.

### Single files

Pass a `.gl` file to `glc check`, `glc run` or `glc build`. No project is required. Try this from the Gale source folder:

```sh
glc check docs/examples/01_hello.gl
glc run docs/examples/01_hello.gl
```

Run `glc help file` for single-file options.

| Single-file command | Purpose |
|---|---|
| `glc check main.gl` | Check one file and its imports without building an executable. |
| `glc run main.gl Ada` | Build a temporary executable and pass it `Ada`. |
| `glc build main.gl --release -o demo` | Build an optimized executable called `demo`. Without `-o`, the executable goes next to the source. |
| `glc lex main.gl` | Show the pieces the compiler reads, such as names and numbers. |
| `glc parse main.gl` | Show how those pieces form a syntax tree. |

### Native objects

An object file contains compiled code that still needs to be linked with other code. For example, this builds the standalone example from the Gale source folder without the usual Gale runtime:

```sh
glc build tests/standalone/hello.gl --no-runtime --no-std -o target/standalone-hello
target/standalone-hello
```

```text
Hello, Gale!
```

This example calls the operating system's `write` function. It still needs system libraries. These options apply to single files:

| Option | Meaning |
|---|---|
| `--emit-object` | With `build`, write a `.o` file for exported functions in the entry module. No `main` is needed. Use with `check` to check those exports. |
| `--link-object adapter.o` | With `build` or `run`, link a trusted `.o` file. Repeat for more objects. Don't combine with `--emit-object`. |
| `--no-runtime` | For an executable, supply an exported `main` returning `i32`. Don't link Gale's application runtime. |
| `--no-std` | Skip the implicit prelude. Requires `--emit-object` or `--no-runtime`. Explicit imports are still possible. |
| `--emit-asm` | With `--backend gust`, also write assembly to a `.s` file. |
| `--emit-llvm` | With `--backend llvm`, also write LLVM's intermediate code to a `.ll` file. |

`extern "C"` describes how a function is called, not which language implements it. `extern "intrinsic"` means the compiler handles the operation. See [external calls and intrinsics](../interop/README.md).

For C code that works with Gale runtime values, use [the matching header](../interop/c/gale.h) from the same compiler revision. A linked object runs with the same access to the system as your own code.

### Editor support

[VS Code](../README.md#editor-support-vs-code) and [Zed](../README.md#editor-support-zed) can highlight `.gl` files, show errors, suggest names, show a type when you hover, jump to definitions and list the symbols in a file.

The language server supplies diagnostics, completion and navigation. See [editor setup](../README.md#editor-support-vs-code).

Use the compiler to confirm diagnostics before committing changes.

### API reference

[Command-line arguments](#arguments-and-defaults) · [Native objects](#native-objects)

## Runtime Safety

### Array bounds

```gale
import { print } from "std/io"

export function main(): void {
  const colors = ["Red", "Green", "Blue"]
  print(colors.last() ?? "No colors")
}
```

```text
Blue
```

Using the array length as an index passes type checking but fails at run time:

```text
panic: index 3 is out of range for length 3
```

The valid indexes here are 0, 1 and 2. The `last` method returns `null` for an empty array.

### Errors and panics

| What happened | What to do |
|---|---|
| `glc check` reports an error | Read the first diagnostic. Correct the source before trying to run it. |
| A lookup returned `null` | Decide whether absence is normal. Test the value or supply a fallback. |
| A call threw an error | Handle it with `catch` or pass it on with `try`. An error left to `main` produces a message on standard error and exit code 1. |
| The program panicked | Find the operation at the reported location. Fix the assumption that made it fail. `catch` doesn't handle panics. |

Exit code zero normally means success. A nonzero code indicates failure.

| Message or example | Likely cause and fix |
|---|---|
| `index 3 is out of range for length 3` | Check both ends of the range. The same rule applies to fixed-length arrays. |
| `integer overflow` | The result won't fit. Check the input bounds or choose a wider integer type before doing the arithmetic. |
| `division by zero` | Check the divisor before integer `/` or `%`. |
| ``the value does not fit in `u8` `` | Check the range before converting. For `u8`, use 0 through 255. |
| `the handle refers to an item that was removed from the pool` | If removal is expected, use `pool.get(handle)` and deal with `null`. |
| `assertion failed` | `assert` received `false`. Check the expected answer as well as the calculation. |
| Your own message | `panic(message)` was called. Trace how the program reached it. |

Use `assert` to check something the code promises, such as a test result. For input a person can mistype, give them a useful error instead. In [Errors and Logging](#propagating-errors), a bad page size says what to change rather than reporting an assertion failure.

### API reference

[Array operations](std.md#arrays) · [Error handling](#errors-and-logging)

## Performance

### Benchmarks

Benchmark release builds with the same inputs and verify that both produce the same result.

From the `hello` project, run `mkdir -p benches` and save this as `benches/sum.gl`:

```gale
export function main(): void {
  const values = range(0, 100_000)
  assert(values.sum() == 4_999_950_000)
}
```

```sh
glc bench --iterations 7
```

The range ends just before 100,000. The assertion checks the sum.

`glc bench` builds each program in `benches/` in release mode. With `--iterations 7` it runs each once to warm up, then times seven complete runs. It reports the median: put the seven times in order and take the fourth.

The time includes starting the program, making the array, adding the numbers and exiting. It excludes compilation. A result of `0 ms` means the reported time rounded to zero. Increase the amount of work before drawing a conclusion.

To ask a different question, replace the file with this version:

```gale
export function main(): void {
  let total = 0
  for (let i = 0; i < 100_000; i++) total += i
  assert(total == 4_999_950_000)
}
```

Run the benchmark again. This version computes the sum without building an array.

### Common performance costs

| If you see this | Check this first |
|---|---|
| A large array copied and then changed | Does the original still need to exist? The first change may copy its contents. `inout` doesn't erase other live copies. |
| Several `map` and `filter` calls | Each produces a result array. Try a loop that keeps just the answer, then measure. |
| A loop that assembles text | If you already have the pieces, try `parts.join(", ")`. If you just need to print lines, don't first build one huge string. |
| A task for every tiny item | Try batches. Starting a thread and sending messages take time. |
| A timer around a short function | Use `nanos()` from `std/time` before and after many calls. Subtract the readings. This clock measures elapsed time, not a calendar date. |

Build the version you intend to deliver with `glc build --release`. Don't compare a debug build of one program with a release build of another. The compiler may remove checks it can prove unnecessary; don't assume a fixed number of machine instructions or allocations for a line of Gale.

### API reference

[Benchmark commands](#project-commands) · [Time](std.md#stdtime)

## Unsafe Code and C

Use `unsafe` for operations whose safety the compiler can’t verify, such as calling a C function.

### Memory layout

An inline array stores a fixed number of elements directly in the record.

```gale
import { print } from "std/io"
import { sizeOf, alignOf } from "std/memory"

type Header = extern "C" {
  tag: u8
  flags: u8[3]
  length: u32
}

export function main(): void {
  const h: Header = { tag: 1, flags: [0, 1, 0], length: 5 }
  print(h.flags[1])
  print(sizeOf<Header>())
  print(alignOf<Header>())
}
```

```text
1
8
4
```

`sizeOf` reports the size in bytes, including padding. `alignOf` reports the required alignment.

Here the tag and three flag bytes occupy the first four bytes. The four-byte length starts at offset 4. A growable `u8[]` would not put three flag bytes there, even if its current length happened to be three.

Padding and byte order can vary. Encode fields explicitly when writing data to a file or network.

`extern "C"` on a record requests C field order and alignment. Use plain data such as fixed-width numbers, inline arrays and other native records. Pass records to C by pointer.

For an inline array, the length must be a positive integer literal. Each element must have a fixed size and need no memory management. The compiler limits inline storage to 65,536 bytes. `u8[]` is a different type: the items live in a growable buffer.

### Calling C functions

The C function `memchr` searches a bounded region of memory for a byte. It returns a pointer to the match or a null pointer.

```gale
import { print } from "std/io"
import { address } from "std/memory"

extern "C" {
  function memchr(data: *u8, value: i32, count: usize): *u8
}

function hasZero(data: u8[]): bool {
  if (data.length == 0) return false
  unsafe {
    const hit = memchr(data.ptr(), 0, usize(data.length))
    return address(hit) != 0
  }
}

export function main(): void {
  print(hasZero([65, 0, 66]))
  print(hasZero([65, 66]))
  print(hasZero([]))
}
```

```text
true
false
false
```

For an ordinary array search, use `includes`. When calling C, check the following:

- The declaration must agree with the C library. `*u8` is an address of byte data. `i32` and `usize` match the C search value and byte count on these systems.
- The array is nonempty, stays alive and doesn't change during the call. Because the elements are bytes, the number of elements is also the number of readable bytes.
- `memchr` only reads. We check the result while the array is still alive and never keep the pointer. A C null pointer is address zero, not Gale's `null` union case.

The `unsafe` block tells readers which checks you took on yourself. Gale can't verify that an external function respects those promises. A wrong declaration or byte count can corrupt memory. Prefer a short wrapper with ordinary Gale inputs and results. For more examples, see [memory operations](std.md#stdmemory) and [a pipe with an inline array](../tests/run/inline_os.gl).

### API reference

[Memory operations](std.md#stdmemory) · [Native objects](#native-objects)

## Library Guide

### Standard library modules

| To do this | Start here |
|---|---|
| Read a file or write text | [std/io](std.md#stdio): `readFile` and `writeFile` can throw `IoError`. `writeFile` replaces the contents. |
| Inspect folders or save a file in one step | [std/fs](std.md#stdfs): `cwd`, `readOptional`, `readDir`, `writeAtomic`. Check each result for an error. |
| Work with a file name | [std/path](std.md#stdpath): `join`, `parent`, `basename`. These work on text, without looking at the disk. |
| Read settings or arguments | [std/process](std.md#stdprocess): `env("HOME")` can be `null`. `args()` leaves out the program name. |
| Measure a duration or pause | [std/time](std.md#stdtime): `nanos`, `millis`, `sleepMs`. |
| Calculate a distance | [std/math](std.md#stdmath): `sqrt(3.0 * 3.0 + 4.0 * 4.0)` gives `5`. |
| Give a child its own Unix terminal | [std/pty](pty.md): `ptyOptions`, `spawnPty`. Drain output, wait and close. |
| Interact with a terminal | [std/terminal](std.md#stdterminal): `isInteractive`, `writeText`, `displayWidth`. Don't mix line input and raw byte reads. |
| Exchange data | [std/net](std.md#stdnet) for TCP, [std/http](std.md#stdhttp) for HTTP and HTTPS, [std/json](std.md#stdjson) for structured data. |

### Larger applications

| If you need to… | Start with… |
|---|---|
| Accept HTTP requests | [std/server](std.md#stdserver) for handlers, streaming and shutdown; [std/assets](assets.md) for static content. |
| Share a typed contract between server and client | [RPC](rpc.md), [std/rpcClient](std.md#stdrpcclient) and [API documentation](rpcDocs.md). |
| Resume work after a restart | [Durable workflows](durable.md). Unlike a running task, a recorded workflow can recover progress. Decide how to handle retries before calling an external service. |
| Convert bytes to text | [std/bytes](std.md#stdbytes) and [std/utf8](std.md#stdutf8). Decide how to handle invalid sequences. |
