module Api
  module V1
    class TripsController < BaseController
      def index
        render json: [{ boat: params[:boat_id], number: 1 }]
      end

      def show
        render json: { number: params[:number] }
      end
    end
  end
end
