module Caves.Models

[<CLIMutable>]
type Cell = { Kind: string; Count: int }

[<CLIMutable>]
type Cave = { Id: int; Name: string; Depth: float; Cells: Cell list }

[<CLIMutable>]
type Rename = { Name: string }

[<CLIMutable>]
type Search = { Page: int option; Name: string option }
