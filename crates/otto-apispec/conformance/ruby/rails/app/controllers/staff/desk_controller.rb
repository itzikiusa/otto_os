module Staff
  class DeskController < ApplicationController
    before_action do
      head :unauthorized unless request.headers['X-Api-Key'] == 'letmein'
    end

    def index
      render json: { open: true }
    end

    def session_info
      render json: { theme: cookies[:theme], trace: request.headers['X-Trace-Id'] || 'none' }
    end

    def drop_cache
      head :no_content
    end
  end
end
