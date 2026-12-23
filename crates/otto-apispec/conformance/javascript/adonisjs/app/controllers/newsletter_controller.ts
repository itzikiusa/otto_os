import type { HttpContext } from '@adonisjs/core/http'

export default class NewsletterController {
  async handle({ request, response }: HttpContext) {
    const email = request.input('email')
    return response.created({ email })
  }
}
