<?php

namespace App\Http\Middleware;

use Closure;
use Illuminate\Http\Request;
use Symfony\Component\HttpFoundation\Response;

class EnsureBearerToken
{
    public function handle(Request $request, Closure $next): Response
    {
        if ($request->bearerToken() !== 'letmein') {
            return response()->json(['error' => 'login needed'], 401)->header('WWW-Authenticate', 'Bearer');
        }

        return $next($request);
    }
}
