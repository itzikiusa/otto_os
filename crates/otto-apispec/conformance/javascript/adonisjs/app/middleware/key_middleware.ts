import type { HttpContext } from '@adonisjs/core/http'
import type { NextFn } from '@adonisjs/core/types/http'

export default class KeyMiddleware {
  async handle(ctx: HttpContext, next: NextFn) {
    if (ctx.request.header('x-api-key') !== 'letmein') {
      return ctx.response.status(401).send({ error: 'key needed' })
    }
    return next()
  }
}
