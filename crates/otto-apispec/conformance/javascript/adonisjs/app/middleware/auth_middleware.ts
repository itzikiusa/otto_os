import type { HttpContext } from '@adonisjs/core/http'
import type { NextFn } from '@adonisjs/core/types/http'

export default class AuthMiddleware {
  async handle({ request, response }: HttpContext, next: NextFn) {
    if (request.header('authorization') !== 'Bearer letmein') {
      return response.unauthorized({ error: 'login needed' })
    }
    return next()
  }
}
