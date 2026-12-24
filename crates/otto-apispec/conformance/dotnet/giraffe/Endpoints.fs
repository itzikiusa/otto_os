module Caves.Endpoints

open Giraffe
open Giraffe.EndpointRouting
open Caves.Handlers

/// The endpoint routing style.
let endpoints =
    [ subRoute
          "/v2"
          [ GET
                [ route "/maps" (json [ "north" ])
                  routef "/maps/%s/pages/%i" (fun (map: string, page: int) -> json {| map = map; page = page |}) ]
            POST [ route "/maps" (setStatusCode 201 >=> text "map") ]
            GET_HEAD [ route "/ping" (text "pong") ] ]
      route "/v2/any" (text "any") ]
