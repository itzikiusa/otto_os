<?php

namespace App\Security;

use Symfony\Component\Security\Core\Exception\BadCredentialsException;
use Symfony\Component\Security\Core\User\InMemoryUser;
use Symfony\Component\Security\Http\AccessToken\AccessTokenHandlerInterface;
use Symfony\Component\Security\Http\Authenticator\Passport\Badge\UserBadge;

final class TokenHandler implements AccessTokenHandlerInterface
{
    public function getUserBadgeFrom(#[\SensitiveParameter] string $accessToken): UserBadge
    {
        if ('letmein' !== $accessToken) {
            throw new BadCredentialsException('Unknown token.');
        }

        return new UserBadge('kim', fn () => new InMemoryUser('kim', null, ['ROLE_MEMBER', 'ROLE_STAFF']));
    }
}
