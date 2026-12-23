/// For run.sh: copies of Giraffe's combinators that note what they build.
module TruthGiraffe

open System.IO
open System.Runtime.CompilerServices
open Microsoft.FSharp.Core.Printf
open Giraffe

type Node =
    | Method of string
    | Path of string
    | Then of Node * Node
    | Choice of Node list
    | Sub of string * Node
    | Other

let private nodes = ConditionalWeakTable<obj, obj>()

let private nodeOf (handler: HttpHandler) =
    match nodes.TryGetValue(box handler) with
    | true, node -> unbox<Node> node
    | _ -> Other

let private note node (handler: HttpHandler) : HttpHandler =
    let fresh: HttpHandler =
        fun next ->
            let inner = handler next
            fun ctx -> inner ctx

    nodes.Add(box fresh, box node)
    fresh

let GET: HttpHandler = note (Method "GET") GET
let POST: HttpHandler = note (Method "POST") POST
let PUT: HttpHandler = note (Method "PUT") PUT
let PATCH: HttpHandler = note (Method "PATCH") PATCH
let DELETE: HttpHandler = note (Method "DELETE") DELETE
let HEAD: HttpHandler = note (Method "HEAD") HEAD
let OPTIONS: HttpHandler = note (Method "OPTIONS") OPTIONS
let route path = note (Path path) (route path)

/// The values of a format have no names: every one is a "*".
let routef (format: PrintfFormat<_, _, _, _, 'T>) (handler: 'T -> HttpHandler) =
    let path = System.Text.RegularExpressions.Regex.Replace(format.Value, "%[a-zA-Z]", "*")
    note (Path path) (routef format handler)

let choose handlers = note (Choice(List.map nodeOf handlers)) (choose handlers)
let subRoute path handler = note (Sub(path, nodeOf handler)) (subRoute path handler)
let (>=>) (first: HttpHandler) (second: HttpHandler) = note (Then(nodeOf first, nodeOf second)) (first >=> second)

type private Found = { Verb: string; Prefix: string; Full: string option }

let rec private walk node (found: Found) =
    match node with
    | Method verb -> [ { found with Verb = verb } ]
    | Path path -> [ { found with Full = Some(found.Prefix + path) } ]
    | Then(first, second) -> walk first found |> List.collect (walk second)
    | Choice nodes -> nodes |> List.collect (fun n -> walk n found)
    | Sub(path, inner) -> walk inner { found with Prefix = found.Prefix + path }
    | Other -> [ found ]

/// Writes the routes of the whole application.
let listed (app: HttpHandler) =
    let rows =
        walk (nodeOf app) { Verb = "ANY"; Prefix = ""; Full = None }
        |> List.choose (fun f -> f.Full |> Option.map (fun path -> $"{f.Verb}\t{path}\t"))

    File.WriteAllLines("extra.tsv", rows)
    app
