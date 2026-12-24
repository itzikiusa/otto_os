module Pond
  class Moon < Grape::API
    version 'v2', using: :accept_version_header, strict: true

    get(:moon) { { phase: 'full' } }
  end

  class KeeperAPI < Grape::API
    http_basic(realm: 'Keepers') { |name, password| name == 'kim' && password == 'letmein' }

    get :pumps do
      { running: 2 }
    end
    params do
      requires :level, type: Integer
    end
    put :pumps do
      { running: params[:level] }
    end
  end

  class PaymentsAPI < Grape::API
    params do
      requires :amount, type: Float
      # One of two shapes.
      requires :method, type: Hash, oneof: [
        proc { requires :iban, type: String },
        proc do
          requires :card, type: String
          optional :holder, type: String
        end
      ]
      optional :email, type: String
      optional :phone, type: String
      exactly_one_of :email, :phone
    end
    post :payments do
      { amount: params[:amount], by: params[:method].keys.first }
    end
  end
end
