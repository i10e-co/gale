; Colors for Gale in Zed. Later patterns win over earlier ones.

(identifier) @variable

; ---------- Types ----------

(type_identifier) @type

((type_identifier) @type.builtin
  (#match? @type.builtin "^(int|float|bool|string|void|never|u8|u16|u32|u64|i8|i16|i32|i64|f32|f64|usize|isize)$"))

(type_parameter name: (type_identifier) @type)

; ---------- Declarations ----------

(function_declaration name: (identifier) @function)
(function_signature name: (identifier) @function)
(parameter name: (identifier) @variable.parameter)
(lambda_parameter name: (identifier) @variable.parameter)
(lambda parameters: (lambda_parameter) @variable.parameter)
(lambda_parameter (identifier) @variable.parameter)
(const_declaration name: (identifier) @constant)
(import_declaration (identifier) @variable)

; ---------- Fields and calls ----------

(property_identifier) @property
(shorthand_field (identifier) @property)

(call_expression function: (identifier) @function)
(call_expression
  function: (member_expression property: (property_identifier) @function.method))

; ---------- Literals ----------

(number) @number
(string) @string
(template_string) @string
(string_fragment) @string
(escape_sequence) @string.escape
[(true) (false)] @boolean
(null) @constant.builtin
(self) @variable.special
(wildcard) @variable.special
(comment) @comment

(template_substitution
  "${" @punctuation.special
  "}" @punctuation.special) @embedded

; ---------- Keywords ----------

[
  "import" "from" "export" "function" "type" "interface" "impl" "extern"
  "const" "let" "new" "as" "of"
] @keyword

[
  "if" "else" "while" "for" "return" "throw" "match"
] @keyword.control

[(break_statement) (continue_statement)] @keyword.control

[
  "try" "catch" "throws" "await" "unsafe"
] @keyword.exception

(inout) @keyword.modifier

; ---------- Operators and punctuation ----------

[
  "=" "+=" "-=" "*=" "/=" "%="
  "==" "!=" "<=" ">=" "&&" "||" "??" "!"
  "+" "-" "*" "/" "%" "&" "|" "++" "--"
  "=>" "?" "?."
] @operator

(binary_expression operator: ["<" ">"] @operator)

["(" ")" "[" "]" "{" "}"] @punctuation.bracket
(type_parameters ["<" ">"] @punctuation.bracket)
(type_arguments ["<" ">"] @punctuation.bracket)

["," "." ":" ";"] @punctuation.delimiter
