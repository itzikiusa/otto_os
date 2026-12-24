import type { HttpContext } from '@adonisjs/core/http'

export default class MembersController {
  async index() {
    return [{ name: 'Kim' }]
  }

  async show({ params }: HttpContext) {
    return { name: params.member }
  }

  async destroy({ response }: HttpContext) {
    return response.noContent()
  }
}
