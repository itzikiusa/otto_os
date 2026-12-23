module Api
  module V1
    class OrdersController < BaseController
      before_action :require_login

      def create
        order = params.permit(:guest, :seats)
        render json: { guest: order[:guest], seats: order[:seats].to_i }, status: 201
      end
    end
  end
end
