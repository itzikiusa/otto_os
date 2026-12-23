module Ponds.Fish

open System.Text.Json.Serialization
open Falco
open Falco.Routing
open Microsoft.AspNetCore.Http

type Fish = { Kind: string; Count: int }

type Pond =
    { Id: int
      Name: string
      [<JsonPropertyName("depth_m")>]
      Depth: float
      Fish: Fish list }

let private sample id name =
    { Id = id; Name = name; Depth = 1.5; Fish = [ { Kind = "carp"; Count = 3 } ] }

let private list: HttpHandler =
    fun ctx ->
        let query = Request.getQuery ctx
        let page = query.GetInt("page", 1)
        let name = query.GetString("name", "any")
        let trace = (Request.getHeaders ctx).GetString "X-Trace-Id"
        Response.ofJson [ sample page (name + trace) ] ctx

let private show: HttpHandler =
    Request.mapRoute (fun r -> r.GetInt "id") (fun id ->
        if id = 0 then
            Response.withStatusCode 404 >> Response.ofEmpty
        else
            Response.ofJson (sample id "mill"))

let private add: HttpHandler =
    Request.mapJson (fun (pond: Pond) -> Response.withStatusCode 201 >> Response.ofJson pond)

let private rename: HttpHandler =
    Request.mapForm (fun f -> f.GetString "name") (fun name -> Response.ofJson {| name = name |})

let private photo: HttpHandler =
    fun ctx ->
        task {
            let! form = Request.getForm ctx
            match form.TryGetFile "photo" with
            | Some file -> return! Response.ofJson {| size = file.Length |} ctx
            | None -> return! (Response.withStatusCode 400 >> Response.ofPlainText "photo missing") ctx
        }

[<Literal>]
let Root = "/api/ponds"

/// Routes of another module.
let endpoints =
    [ get Root list
      post Root add
      all (Root + "/{id:int}") [ GET, show; PUT, add; DELETE, (Response.withStatusCode 204 >> Response.ofEmpty) ]
      patch $"{Root}/{{id}}/name" rename
      post $"{Root}/{{id}}/photo" photo ]
