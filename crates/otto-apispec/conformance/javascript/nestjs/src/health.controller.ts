import { Controller, Get, Head, Header, HttpCode, Options, Redirect, VERSION_NEUTRAL, All, Req, Search } from '@nestjs/common';
import { ApiExcludeEndpoint } from '@nestjs/swagger';
import type { Request } from 'express';

@Controller({ version: VERSION_NEUTRAL })
export class HealthController {
  @Get('health')
  @Header('Cache-Control', 'no-store')
  health(): string {
    return 'ok';
  }

  @Get('metrics')
  metrics() {
    return '';
  }

  @Head('ready')
  ready() {}

  @Options('ready')
  @HttpCode(204)
  preflight() {}

  @Get('old')
  @Redirect('/health', 301)
  old() {}

  @All('echo')
  @ApiExcludeEndpoint()
  echo(@Req() req: Request) {
    return { method: req.method };
  }
}
