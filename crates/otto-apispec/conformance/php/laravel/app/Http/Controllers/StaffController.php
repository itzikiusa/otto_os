<?php

namespace App\Http\Controllers;

use Illuminate\Http\Request;

class StaffController extends Controller
{
    public function session(Request $request)
    {
        return ['theme' => $request->cookie('theme'), 'trace' => $request->header('X-Trace-Id', 'none')];
    }

    public function dropCache(string $region)
    {
        return response()->noContent();
    }
}
