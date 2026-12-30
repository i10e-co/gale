(function_declaration
  "export"? @context
  "function" @context
  name: (_) @name) @item

(function_signature
  "function"? @context
  name: (_) @name) @item

(type_declaration
  "export"? @context
  "type" @context
  name: (_) @name) @item

(type_declaration
  value: (object_type
    (field_declaration name: (_) @name) @item))

(interface_declaration
  "export"? @context
  "interface" @context
  name: (_) @name) @item

(impl_block
  "impl" @context
  type: (_) @name) @item

(extern_block
  "extern" @context
  abi: (_) @name) @item

(const_declaration
  "export"? @context
  "const" @context
  name: (_) @name) @item
