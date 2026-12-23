import { Controller, Post } from '@nestjs/common';

@Controller('hooks')
export class HooksController {
  @Post(process.env.APP_HOOK_PATH)
  receive() {
    return {};
  }
}
