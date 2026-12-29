# test.type = 'pass'

# static typing of null
let typecheck = [
  null : Null,
  { foo = null } : { foo : Null },
  [null, null] : Array Null,
  (fun x => x) null : Null,
  match { 'Foo => null, 'Bar => null } : [| 'Foo, 'Bar |] -> Null,

  # Null <: Dyn
  null : Dyn,
  (let x = null in x) : Dyn,
  [null] : Array Dyn,
  { foo = null } : { _ : Dyn },
  match { 'Foo => null } : [| 'Foo |] -> Dyn,
] in

true
