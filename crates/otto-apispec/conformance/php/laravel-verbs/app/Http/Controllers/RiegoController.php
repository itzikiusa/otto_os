<?php

namespace App\Http\Controllers;

class RiegoController
{
    public function create()
    {
        return 'formulario';
    }

    public function store()
    {
        return ['riego' => true];
    }

    public function show()
    {
        return ['riego' => true];
    }

    public function edit()
    {
        return 'formulario';
    }

    public function update()
    {
        return ['riego' => false];
    }

    public function destroy()
    {
        return response()->noContent();
    }
}
