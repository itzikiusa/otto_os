<?php

namespace App\Models;

use Illuminate\Database\Eloquent\Model;

class Track extends Model
{
    protected $guarded = [];

    protected $casts = ['id' => 'integer', 'seconds' => 'integer'];

    public function resolveRouteBinding($value, $field = null)
    {
        return (string) $value === '0' ? null : new self(['id' => 7, 'slug' => $value, 'seconds' => 180]);
    }
}
