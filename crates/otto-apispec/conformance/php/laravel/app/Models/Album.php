<?php

namespace App\Models;

use Illuminate\Database\Eloquent\Model;

class Album extends Model
{
    protected $guarded = [];

    protected $casts = ['id' => 'integer', 'price' => 'float', 'shared' => 'boolean', 'tags' => 'array'];

    public static function sample(array $changes = []): self
    {
        return new self([...['id' => 1, 'title' => 'Lake', 'price' => 2.5, 'shared' => false, 'tags' => ['blue']], ...$changes]);
    }

    /** No database here: every number but 0 exists. */
    public function resolveRouteBinding($value, $field = null)
    {
        return (string) $value === '0' ? null : self::sample(['id' => 7]);
    }

    /** The scoped routes look a track up below its album. */
    public function resolveChildRouteBinding($childType, $value, $field)
    {
        return (string) $value === '0' ? null : new Track(['id' => 7, 'slug' => $value, 'seconds' => 180]);
    }
}
