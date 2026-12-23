<?php

namespace App\Http\Controllers;

use Illuminate\Http\Request;

class PlantaController
{
    public function index()
    {
        return [['id' => 1, 'nombre' => 'Tomate']];
    }

    public function create()
    {
        return 'formulario';
    }

    public function store(Request $request)
    {
        return response()->json(['id' => 2, 'nombre' => $request->input('nombre')], 201);
    }

    public function show(string $id)
    {
        return ['id' => $id];
    }

    public function edit(string $id)
    {
        return "formulario $id";
    }

    public function update(Request $request, string $id)
    {
        return ['id' => $id, 'nombre' => $request->input('nombre')];
    }

    public function destroy(string $id)
    {
        return response()->noContent();
    }
}
