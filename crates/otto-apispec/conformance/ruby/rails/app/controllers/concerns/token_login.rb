module TokenLogin
  extend ActiveSupport::Concern

  included do
    include ActionController::HttpAuthentication::Token::ControllerMethods
  end

  private

  def require_login
    authenticate_or_request_with_http_token { |token, _options| token == 'letmein' }
  end
end
