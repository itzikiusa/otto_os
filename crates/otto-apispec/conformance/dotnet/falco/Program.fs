module Ponds.Program

open System
open Falco
open Falco.Routing
open Microsoft.AspNetCore.Builder
open Microsoft.AspNetCore.Http

let private done': HttpHandler = Response.withStatusCode 204 >> Response.ofEmpty

/// Wraps a handler in a login.
let private secured (inner: HttpHandler) : HttpHandler =
    fun ctx ->
        if ctx.Request.Headers.Authorization.ToString() = "Bearer letmein" then
            inner ctx
        else
            (Response.withStatusCode 401
             >> Response.withHeaders [ "WWW-Authenticate", "Bearer" ]
             >> Response.ofEmpty)
                ctx

let private misc =
    [ get "/" (Response.ofPlainText "ponds")
      mapGet "/hello/{name:alpha}/{greeting?}" (fun r -> r.GetString("greeting", "hi") + r.GetString "name") Response.ofPlainText
      get "/files/{*path}" (Request.mapRoute (fun r -> r.GetString "path") Response.ofPlainText)
      head "/probe" done'
      options "/probe" done'
      trace "/trace" done'
      any "/any" done'
      get "/staff/rota" (secured (Response.ofJson [ "Ann" ]))
      delete "/staff/{name}" (secured done')
      for side in [ "east"; "west" ] do
          get $"/banks/{side}" (Response.ofPlainText side)
      post (Environment.GetEnvironmentVariable "APP_HOOK_PATH") done' ]

[<EntryPoint>]
let main args =
    let app = WebApplication.CreateBuilder(args).Build()
    app.UseRouting().UseFalco(misc @ Fish.endpoints) |> ignore
    app.Run()
    0
