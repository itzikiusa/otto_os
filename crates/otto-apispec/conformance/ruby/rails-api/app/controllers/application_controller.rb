class ApplicationController < ActionController::API
  before_action :authenticate

  private

  def authenticate
    render json: { error: 'login needed' }, status: :unauthorized if request.authorization != 'Bearer letmein'
  end
end
