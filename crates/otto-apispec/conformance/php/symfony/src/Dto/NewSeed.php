<?php

namespace App\Dto;

use Symfony\Component\Validator\Constraints as Assert;

final class NewSeed
{
    /** @param list<string> $tags */
    public function __construct(
        #[Assert\NotBlank]
        #[Assert\Length(max: 100)]
        public string $title,
        public ?float $price = null,
        public array $tags = [],
        public ?Origin $origin = null,
    ) {
    }
}
