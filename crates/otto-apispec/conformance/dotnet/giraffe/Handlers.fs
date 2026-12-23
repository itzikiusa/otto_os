module Caves.Handlers

open Giraffe
open Microsoft.AspNetCore.Http
open Caves.Models

let sample id name =
    { Id = id; Name = name; Depth = 80.5; Cells = [ { Kind = "crystal"; Count = 4 } ] }

let listCaves: HttpHandler =
    fun next ctx ->
        let page = ctx.TryGetQueryStringValue "page" |> Option.map int |> Option.defaultValue 1
        let name = ctx.TryGetQueryStringValue "name" |> Option.defaultValue "any"
        let trace = ctx.TryGetRequestHeader "X-Trace-Id" |> Option.defaultValue ""
        json [ sample page (name + trace) ] next ctx

let showCave (id: int) : HttpHandler =
    if id = 0 then RequestErrors.NOT_FOUND "no such cave" else json (sample id "deep")

let addCave: HttpHandler =
    fun next ctx ->
        task {
            let! cave = ctx.BindJsonAsync<Cave>()
            return! (setStatusCode 201 >=> json cave) next ctx
        }

let replaceCave (_: int) : HttpHandler = bindJson<Cave> (fun cave -> json cave)

let renameCave (_: int) : HttpHandler = bindForm<Rename> None (fun form -> json form)

let photo (_: int) : HttpHandler =
    fun next ctx ->
        match ctx.Request.HasFormContentType with
        | true ->
            let file = ctx.Request.Form.Files["photo"]
            json {| size = file.Length |} next ctx
        | false -> RequestErrors.BAD_REQUEST "photo missing" next ctx

let mustLogin: HttpHandler =
    authorizeRequest
        (fun ctx -> ctx.Request.Headers.Authorization.ToString() = "Bearer letmein")
        (setHttpHeader "WWW-Authenticate" "Bearer" >=> setStatusCode 401 >=> text "login")

let caveRoutes: HttpHandler =
    choose
        [ GET >=> choose [ route "" >=> listCaves; routef "/%i" showCave ]
          POST >=> choose [ route "" >=> addCave; routef "/%i/photo" photo ]
          PUT >=> routef "/%i" replaceCave
          PATCH >=> routef "/%i/name" renameCave
          DELETE >=> mustLogin >=> routef "/%i" (fun _ -> Successful.NO_CONTENT) ]
