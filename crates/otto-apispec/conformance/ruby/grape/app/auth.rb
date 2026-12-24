module Pond
  # A login strategy of its own: Authorization: Bearer letmein
  class BearerAuth
    def initialize(app, *)
      @app = app
    end

    def call(env)
      return [401, { 'www-authenticate' => 'Bearer', 'content-type' => 'text/plain' }, ['login needed']] unless env['HTTP_AUTHORIZATION'] == 'Bearer letmein'

      @app.call(env)
    end
  end

  Grape::Middleware::Auth::Strategies.add(:bearer, BearerAuth, ->(_options) { [] })

  module LoginHelpers
    def require_login!
      error!({ error: 'login needed' }, 401) unless headers['authorization'] == 'Bearer letmein' || headers['Authorization'] == 'Bearer letmein'
    end
  end
end
