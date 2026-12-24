<?php

namespace App\Http\Controllers;

use Illuminate\Http\Request;

class ProfileController extends Controller
{
    public function create()
    {
        return 'a form';
    }

    public function store(Request $request)
    {
        return ['name' => $request->name];
    }

    public function show()
    {
        return ['name' => 'Kim'];
    }

    public function edit()
    {
        return 'a form';
    }

    public function update(Request $request)
    {
        return ['name' => $request->input('name')];
    }

    public function destroy()
    {
        return response()->noContent();
    }
}
