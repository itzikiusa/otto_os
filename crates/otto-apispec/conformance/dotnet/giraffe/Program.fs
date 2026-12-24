module Caves.Program

open System
open Giraffe
open Giraffe.EndpointRouting
open Microsoft.AspNetCore.Builder
open Microsoft.Extensions.DependencyInjection
open Caves.Handlers

module Classic =
    open Giraffe

    let private staff =
        mustLogin
        >=> choose
                [ GET >=> route "/rota" >=> json [ "Ann" ]
                  route "/rota" >=> DELETE >=> Successful.NO_CONTENT ]

    let webApp: HttpHandler =
        choose
            [ GET >=> route "/" >=> text "caves"
              subRoute "/api" (choose [ subRoute "/caves" caveRoutes; route "/ping" >=> text "pong" ])
              subRoute "/staff" staff
              GET >=> routef "/walks/%s/%i" (fun (walk, no) -> json {| walk = walk; no = no |})
              HEAD >=> route "/probe" >=> Successful.NO_CONTENT
              OPTIONS >=> route "/probe" >=> Successful.NO_CONTENT
              choose [ for side in [ "east"; "west" ] -> GET >=> route ("/sides/" + side) >=> text side ]
              POST >=> route (Environment.GetEnvironmentVariable "APP_HOOK_PATH") >=> Successful.NO_CONTENT
              RequestErrors.NOT_FOUND "nothing" ]

[<EntryPoint>]
let main args =
    let builder = WebApplication.CreateBuilder(args)
    builder.Services.AddGiraffe() |> ignore
    let app = builder.Build()
    app.UseRouting() |> ignore
    app.UseEndpoints(fun e -> e.MapGiraffeEndpoints Endpoints.endpoints) |> ignore
    app.UseGiraffe Classic.webApp
    app.Run()
    0
