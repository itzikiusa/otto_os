module Api
  module V1
    class BoatsController < BaseController
      BOAT = { id: 1, title: 'Otter', price: 2.5, sold: false, tags: ['row'] }.freeze

      before_action :require_login, only: %i[create destroy]
      before_action :set_boat, only: %i[show update]

      def index
        limit = params.fetch(:limit, 10).to_i
        render json: { boats: [BOAT] * [limit, 2].min, tag: params[:tag] }
      end

      def show
        render json: @boat
      end

      def create
        boat = params.expect(boat: [:title, :price, { tags: [], origin: %i[country year] }])
        render json: BOAT.merge(id: 2, title: boat[:title], price: boat[:price] || 1.5), status: :created
      end

      def update
        render json: @boat.merge(boat_params.to_h.symbolize_keys)
      end

      def destroy
        head :no_content
      end

      def popular
        render json: [BOAT]
      end

      def launch
        render json: { launched: true }, status: :accepted
      end

      def log
        render json: { boat: params[:boat_id], lines: [] }
      end

      def photo
        upload = params.require(:photo)
        render json: { name: upload.original_filename, note: params[:note] }
      end

      private

      def set_boat
        return render json: { error: 'no such boat' }, status: :not_found if params[:id] == '0'

        @boat = BOAT.merge(id: params[:id].to_i)
      end

      def boat_params
        params.require(:boat).permit(:title, :price)
      end
    end
  end
end
