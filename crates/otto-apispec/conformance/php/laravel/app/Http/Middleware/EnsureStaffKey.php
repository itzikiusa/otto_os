<?php

namespace App\Http\Middleware;

use Closure;
use Illuminate\Http\Request;

class EnsureStaffKey
{
    public function handle(Request $request, Closure $next)
    {
        abort_unless($request->header('X-Api-Key') === 'letmein', 401);

        return $next($request);
    }
}
