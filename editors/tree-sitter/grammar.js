/**
 * Tree-sitter grammar for Gale.
 *
 * Editors use this grammar for colors, the outline, bracket matching and
 * indentation. The compiler does not use it: the real parser is
 * toolchain/frontend/syntax/src/parser.rs. Keep the two in step.
 *
 * Statements end at `;`, at a new line, or before `}`. This grammar does
 * not track new lines, so statements have no separator. Precedence picks
 * the same reading as the compiler in almost every case.
 */

const PREC = {
  assign: 1,
  ternary: 2,
  coalesce: 3,
  or: 4,
  and: 5,
  bit_or: 6,
  bit_and: 7,
  equality: 8,
  compare: 9,
  add: 10,
  mul: 11,
  unary: 12,
  postfix: 13,
  call: 14,
  member: 15,
};

const typeId = ($) => alias($.identifier, $.type_identifier);
const propId = ($) => alias($.identifier, $.property_identifier);

const commaSep = (rule) => optional(seq(rule, repeat(seq(',', rule)), optional(',')));
const commaSep1 = (rule) => seq(rule, repeat(seq(',', rule)), optional(','));

module.exports = grammar({
  name: 'gale',

  extras: ($) => [/\s/, $.comment],

  word: ($) => $.identifier,

  supertypes: ($) => [$._item, $._statement, $._expression, $._type, $._pattern],

  conflicts: ($) => [
    // Keep both parses of `<` until a closing type list and call suffix disambiguate it.
    [$._expression, $.call_expression],
    [$._primary, $.lambda_parameter],
    [$._primary, $.shorthand_field],
    [$.block, $.object],
    [$.function_type_parameter, $.parenthesized_type],
  ],

  rules: {
    source_file: ($) => repeat(choice($._item, ';')),

    _item: ($) =>
      choice(
        $.import_declaration,
        $.function_declaration,
        $.type_declaration,
        $.interface_declaration,
        $.impl_block,
        $.extern_block,
        $.const_declaration,
      ),

    // ---------- Items ----------

    import_declaration: ($) =>
      seq('import', choice(seq('{', commaSep($.identifier), '}'), field('namespace', $.identifier)), 'from', field('source', $.string)),

    function_declaration: ($) =>
      seq(
        optional('export'),
        'function',
        field('name', $.identifier),
        optional(field('type_parameters', $.type_parameters)),
        field('parameters', $.parameters),
        optional(seq(':', field('return_type', $._type))),
        optional(seq('throws', field('throws', $._type))),
        field('body', $.block),
      ),

    function_signature: ($) =>
      seq(
        optional('function'),
        field('name', $.identifier),
        optional(field('type_parameters', $.type_parameters)),
        field('parameters', $.parameters),
        optional(seq(':', field('return_type', $._type))),
        optional(seq('throws', field('throws', $._type))),
      ),

    parameters: ($) => seq('(', commaSep($.parameter), ')'),

    parameter: ($) =>
      seq(
        optional($.inout),
        choice($.self, seq(field('name', $.identifier), ':', field('type', $._type))),
      ),

    inout: (_) => 'inout',

    type_parameters: ($) => seq('<', commaSep1($.type_parameter), '>'),

    type_parameter: ($) =>
      seq(field('name', typeId($)), optional(seq(':', $._type_postfix, repeat(seq('+', $._type_postfix))))),

    type_declaration: ($) =>
      seq(
        optional('export'),
        'type',
        field('name', typeId($)),
        optional(field('type_parameters', $.type_parameters)),
        '=',
        field('value', $._type),
      ),

    interface_declaration: ($) =>
      seq(
        optional('export'),
        'interface',
        field('name', typeId($)),
        optional(field('type_parameters', $.type_parameters)),
        field('body', $.interface_body),
      ),

    interface_body: ($) => seq('{', repeat(choice($.function_signature, ';')), '}'),

    impl_block: ($) =>
      seq(
        'impl',
        optional(field('type_parameters', $.type_parameters)),
        field('type', $._type_postfix),
        field('body', $.impl_body),
      ),

    impl_body: ($) => seq('{', repeat(choice($.function_declaration, ';')), '}'),

    extern_block: ($) => seq(optional('export'), 'extern', field('abi', $.string), field('body', $.extern_body)),

    extern_body: ($) => seq('{', repeat(choice($.function_signature, $.opaque_type, $.extern_impl, ';')), '}'),

    opaque_type: ($) =>
      seq('type', field('name', typeId($)), optional(field('type_parameters', $.type_parameters))),

    extern_impl: ($) =>
      seq(
        'impl',
        optional(field('type_parameters', $.type_parameters)),
        field('type', $._type_postfix),
        '{',
        repeat(choice($.function_signature, ';')),
        '}',
      ),

    const_declaration: ($) => seq(optional('export'), $._let_body_const),

    _let_body_const: ($) =>
      seq(
        'const',
        field('name', $.identifier),
        optional(seq(':', field('type', $._type))),
        '=',
        field('value', $._expression),
      ),

    // ---------- Types ----------

    _type: ($) => choice($._type_postfix, $.union_type),

    union_type: ($) =>
      prec.left(choice(seq('|', $._type_postfix), seq($._type, '|', $._type_postfix))),

    _type_postfix: ($) => choice($._type_primary, $.array_type),

    _type_primary: ($) =>
      choice(
        typeId($),
        $.qualified_type,
        $.generic_type,
        $.object_type,
        $.literal_type,
        $.pointer_type,
        $.null,
        $.parenthesized_type,
        $.function_type,
      ),

    function_type: ($) =>
      prec.right(
        seq(
          '(',
          commaSep($.function_type_parameter),
          ')',
          '=>',
          field('return_type', $._type),
        ),
      ),

    function_type_parameter: ($) =>
      seq(optional($.inout), optional(seq(field('name', $.identifier), ':')), field('type', $._type)),

    parenthesized_type: ($) => seq('(', $._type, ')'),

    qualified_type: ($) => seq($.identifier, '.', typeId($)),

    generic_type: ($) => seq(field('name', choice(typeId($), $.qualified_type)), field('arguments', $.type_arguments)),

    type_arguments: ($) => seq('<', commaSep1($._type), '>'),

    array_type: ($) => prec(1, seq(field('element', $._type_postfix), '[', optional(field('length', $.number)), ']')),

    pointer_type: ($) => seq('*', $._type_primary),

    object_type: ($) => seq(
      optional(seq('extern', field('abi', $.string))),
      '{', repeat(seq($.field_declaration, optional(choice(',', ';')))), '}',
    ),

    field_declaration: ($) => seq(field('name', propId($)), ':', field('type', $._type)),

    literal_type: ($) => $.string,

    // ---------- Statements ----------

    block: ($) => seq('{', repeat($._statement), '}'),

    _statement: ($) =>
      choice(
        $.let_statement,
        $.expression_statement,
        $.return_statement,
        $.if_statement,
        $.while_statement,
        $.for_statement,
        $.for_of_statement,
        $.break_statement,
        $.continue_statement,
        $.throw_statement,
        $.unsafe_block,
        $.block,
        $.empty_statement,
      ),

    empty_statement: (_) => ';',

    let_statement: ($) => seq($._let_decl),

    _let_decl: ($) =>
      seq(
        choice('let', 'const'),
        choice(
          seq(
            field('name', $.identifier),
            optional(seq(':', field('type', $._type))),
            optional(seq('=', field('value', $._expression))),
          ),
          seq('{', commaSep1(field('name', $.identifier)), '}', '=', field('value', $._expression)),
        ),
      ),

    expression_statement: ($) => seq($._expression),

    return_statement: ($) => prec.right(seq('return', optional($._expression))),

    if_statement: ($) =>
      prec.right(
        seq(
          'if',
          '(',
          field('condition', $._expression),
          ')',
          field('consequence', $._statement),
          optional(seq('else', field('alternative', $._statement))),
        ),
      ),

    while_statement: ($) => seq('while', '(', field('condition', $._expression), ')', field('body', $._statement)),

    for_statement: ($) =>
      seq(
        'for',
        '(',
        optional(field('initializer', choice($._let_decl, $._expression))),
        ';',
        optional(field('condition', $._expression)),
        ';',
        optional(field('increment', $._expression)),
        ')',
        field('body', $._statement),
      ),

    for_of_statement: ($) =>
      seq(
        'for',
        '(',
        choice('let', 'const'),
        field('name', $.identifier),
        'of',
        field('value', $._expression),
        ')',
        field('body', $._statement),
      ),

    break_statement: (_) => 'break',

    continue_statement: (_) => 'continue',

    throw_statement: ($) => seq('throw', $._expression),

    unsafe_block: ($) => seq('unsafe', $.block),

    // ---------- Expressions ----------

    _expression: ($) =>
      choice(
        $._primary,
        $.assignment_expression,
        $.ternary_expression,
        $.binary_expression,
        $.unary_expression,
        $.update_expression,
        $.lambda,
      ),

    _primary: ($) =>
      choice(
        $.identifier,
        $.self,
        $.number,
        $.string,
        $.template_string,
        $.true,
        $.false,
        $.null,
        $.parenthesized_expression,
        $.array,
        $.object,
        $.new_expression,
        $.match_expression,
        $.catch_expression,
        $.call_expression,
        $.member_expression,
        $.index_expression,
      ),

    parenthesized_expression: ($) => seq('(', $._expression, ')'),

    array: ($) => seq('[', commaSep($._expression), ']'),

    object: ($) => seq('{', commaSep(choice($.pair, $.shorthand_field)), '}'),

    pair: ($) => seq(field('key', propId($)), ':', field('value', $._expression)),

    shorthand_field: ($) => $.identifier,

    new_expression: ($) => prec(PREC.call, seq('new', field('type', $._type_postfix), field('arguments', $.arguments))),

    match_expression: ($) => seq('match', '(', field('value', $._expression), ')', field('body', $.match_body)),

    catch_expression: ($) => seq('catch', '(', field('value', $._expression), ')', field('body', $.match_body)),

    match_body: ($) => seq('{', commaSep($.match_arm), '}'),

    match_arm: ($) =>
      seq(field('pattern', $._pattern), '=>', field('body', choice($.block, $._expression))),

    call_expression: ($) => prec.dynamic(1, seq(
      field('function', $._primary),
      optional(field('type_arguments', $.type_arguments)),
      field('arguments', $.arguments),
    )),

    arguments: ($) => seq('(', commaSep($._expression), ')'),

    member_expression: ($) =>
      prec(
        PREC.member,
        seq(field('object', $._primary), choice('.', '?.'), field('property', propId($))),
      ),

    index_expression: ($) =>
      prec(PREC.call, seq(field('object', $._primary), '[', field('index', $._expression), ']')),

    update_expression: ($) => prec.left(PREC.postfix, seq(field('argument', $._primary), choice('++', '--'))),

    unary_expression: ($) =>
      prec(PREC.unary, seq(field('operator', choice('!', '-', '&', 'try', 'await')), field('argument', $._expression))),

    binary_expression: ($) => {
      const table = [
        ['??', PREC.coalesce],
        ['||', PREC.or],
        ['&&', PREC.and],
        ['|', PREC.bit_or],
        ['&', PREC.bit_and],
        [choice('==', '!='), PREC.equality],
        [choice('<', '<=', '>', '>='), PREC.compare],
        [choice('+', '-'), PREC.add],
        [choice('*', '/', '%'), PREC.mul],
      ];
      return choice(
        ...table.map(([op, p]) =>
          prec.left(p, seq(field('left', $._expression), field('operator', op), field('right', $._expression))),
        ),
      );
    },

    ternary_expression: ($) =>
      prec.right(
        PREC.ternary,
        seq(
          field('condition', $._expression),
          '?',
          field('consequence', $._expression),
          ':',
          field('alternative', $._expression),
        ),
      ),

    assignment_expression: ($) =>
      prec.right(
        PREC.assign,
        seq(
          field('left', $._expression),
          field('operator', choice('=', '+=', '-=', '*=', '/=', '%=')),
          field('right', $._expression),
        ),
      ),

    lambda: ($) =>
      prec.right(
        PREC.assign,
        seq(
          field('parameters', choice(alias($.identifier, $.lambda_parameter), $.parameter_list_lambda)),
          '=>',
          field('body', choice($.block, $._expression)),
        ),
      ),

    parameter_list_lambda: ($) => seq('(', commaSep($.lambda_parameter), ')'),

    lambda_parameter: ($) =>
      choice(
        $.identifier,
        seq($.inout, field('name', $.identifier), optional(seq(':', field('type', $._type)))),
        seq(field('name', $.identifier), ':', field('type', $._type)),
      ),

    // ---------- Patterns ----------

    _pattern: ($) => choice($.wildcard, $.identifier, $._literal_pattern, $.object_pattern, $.typed_pattern),

    wildcard: (_) => '_',

    _literal_pattern: ($) => choice($.number, $.string, $.true, $.false, $.null, $.negative_number),

    negative_number: ($) => seq('-', $.number),

    object_pattern: ($) => seq('{', commaSep(choice($.field_pattern, alias($.identifier, $.shorthand_field))), '}'),

    field_pattern: ($) => seq(field('key', propId($)), ':', field('pattern', $._pattern)),

    typed_pattern: ($) =>
      seq(field('pattern', choice($.identifier, $.wildcard, $.object_pattern)), 'as', field('type', $._type_postfix)),

    // ---------- Tokens ----------

    identifier: (_) => /[A-Za-z_][A-Za-z0-9_]*/,

    self: (_) => 'self',
    true: (_) => 'true',
    false: (_) => 'false',
    null: (_) => 'null',

    number: (_) =>
      token(
        choice(
          /0[xX][0-9a-fA-F_]+/,
          /[0-9][0-9_]*(\.[0-9][0-9_]*)?([eE][+-]?[0-9][0-9_]*)?/,
        ),
      ),

    string: ($) =>
      choice(
        seq('"', repeat(choice($.string_fragment, $.escape_sequence)), '"'),
        seq("'", repeat(choice(alias(/[^'\\\n]+/, $.string_fragment), $.escape_sequence)), "'"),
      ),

    string_fragment: (_) => token.immediate(prec(1, /[^"\\\n]+/)),

    escape_sequence: (_) => token.immediate(seq('\\', choice(/u\{[0-9a-fA-F]+\}/, /[^u\n]/))),

    template_string: ($) =>
      seq(
        '`',
        repeat(
          choice(
            alias($._template_chars, $.string_fragment),
            alias($._template_dollar, $.string_fragment),
            $.escape_sequence,
            $.template_substitution,
          ),
        ),
        '`',
      ),

    _template_chars: (_) => token.immediate(prec(1, /([^`$\\]|\$[^{`\\])+/)),

    _template_dollar: (_) => token.immediate(prec(-1, '$')),

    template_substitution: ($) => seq('${', $._expression, '}'),

    comment: (_) => token(choice(seq('//', /[^\n]*/), seq('/*', /[^*]*\*+([^/*][^*]*\*+)*/, '/'))),
  },
});
