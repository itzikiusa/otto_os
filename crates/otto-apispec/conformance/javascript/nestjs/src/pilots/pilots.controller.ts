import { Controller, Get, Param, Post, Res } from '@nestjs/common';
import type { Response } from 'express';

@Controller('/pilots')
export class PilotsController {
  @Get('/')
  all() {
    return [{ name: 'Ada', boats: 2 }];
  }

  @Post(':name/assign')
  assign(@Param('name') name: string, @Res() res: Response) {
    res.status(202).json({ name });
  }
}
