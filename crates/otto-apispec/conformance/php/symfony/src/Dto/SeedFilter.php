<?php

namespace App\Dto;

use Symfony\Component\Validator\Constraints as Assert;

final class SeedFilter
{
    public function __construct(
        public ?string $tag = null,
        #[Assert\Positive]
        public int $limit = 10,
    ) {
    }
}
